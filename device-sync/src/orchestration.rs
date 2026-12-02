use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use nimbra_core::settings::Settings;
use serde::{Deserialize, Serialize};

use crate::client::parse_id;
use crate::signatures::{
    SignatureBaseline, SignatureDelta, SignatureRestore, SignatureSet, plan_signatures,
};
use crate::{
    AppPassword, MailboxConfig, MailboxProfile, PortableSetting, SettingKey, SyncClient, SyncError,
    VersionedSetting,
};

/// Implement this with a consent-tracked native secret source. Called only for a
/// selected, valid password mailbox upload after project and user checks.
#[cfg_attr(feature = "uniffi", uniffi::export(with_foreign))]
pub trait EnrollmentCredentials: Send + Sync {
    fn app_password(&self, local_id: String) -> Result<Option<Arc<AppPassword>>, SyncError>;
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SyncScope {
    pub project: String,
    pub user_id: String,
}

/// Private per-device bookkeeping. Store separately per scope in app-private storage.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct DeviceState {
    pub scope: SyncScope,
    pub settings: Vec<VersionedSetting>,
    pub mailboxes: Vec<MailboxLink>,
    pub signatures: Vec<SignatureBaseline>,
    #[serde(default)]
    pub signature_restores: Vec<SignatureRestore>,
    #[serde(default)]
    pub mailbox_reservations: Vec<MailboxReservation>,
    #[serde(default)]
    pub setting_guards: Vec<SettingGuard>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct MailboxReservation {
    pub sync_id: String,
    pub local_id: String,
    pub config: MailboxConfig,
    pub revision: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SettingGuard {
    pub expected: PortableSetting,
    pub next: VersionedSetting,
    pub blocked: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct MailboxLink {
    pub sync_id: String,
    pub local_id: String,
    pub revision: i64,
    pub suppressed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct LocalAccount {
    pub local_id: String,
    pub email: String,
    /// Absent for provider OAuth accounts. Those can still have portable signatures.
    pub password_mailbox: Option<MailboxConfig>,
    pub signatures: SignatureSet,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct DeviceLocal {
    pub settings: Vec<PortableSetting>,
    pub accounts: Vec<LocalAccount>,
}

impl DeviceLocal {
    /// Takes a read-only projection of the platform's live core settings.
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            settings: SettingKey::ALL
                .iter()
                .map(|key| key.read_from(settings))
                .collect(),
            accounts: settings
                .accounts
                .iter()
                .map(|account| LocalAccount {
                    local_id: account.id.clone(),
                    email: account.email.clone(),
                    password_mailbox: MailboxConfig::from_account(account).ok(),
                    signatures: SignatureSet::from_settings(settings, &account.id),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct MailboxUpload {
    pub local_id: String,
    pub sync_id: String,
    /// Zero for enrollment. Rotation requires a matching link and an observed revision.
    pub expected_revision: i64,
}

#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct DeviceRequest {
    /// Match the identity the portal is currently operating for against the RPC result.
    pub expected_user_id: String,
    pub state: Option<DeviceState>,
    pub local: DeviceLocal,
    /// Explicitly opted-in keys. A usable local value is required for every selected key.
    pub setting_keys: Vec<SettingKey>,
    pub restore_mailboxes: bool,
    pub mailbox_uploads: Vec<MailboxUpload>,
    pub restore_signatures: bool,
    /// Explicitly opted-in local account IDs. Only their owned signature sets can upload.
    pub signature_upload_local_ids: Vec<String>,
    /// Exact native identities explicitly removed from this installation.
    pub removed_local_ids: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SettingDelta {
    pub expected: PortableSetting,
    pub next: VersionedSetting,
}

impl SettingDelta {
    /// Apply to the live settings only if this field still has the value seen by sync.
    /// A replay after a successful apply is also safe.
    pub fn apply_to(&self, settings: &mut Settings) -> Result<bool, SyncError> {
        if self.expected.key != self.next.setting.key {
            return Err(SyncError::Protocol);
        }
        let local = self.expected.key.read_from(settings);
        if local == self.next.setting {
            return Ok(true);
        }
        if local != self.expected {
            return Ok(false);
        }
        self.next.setting.apply_to(settings)?;
        Ok(true)
    }
}

#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct MailboxDelta {
    pub profile: MailboxProfile,
    /// Present only on refresh of a linked, still-configured local mailbox.
    pub local_id: Option<String>,
    /// Persist delta.state before creating or recovering this reserved mailbox.
    pub reservation: Option<MailboxReservation>,
    pub app_password: Arc<AppPassword>,
}

impl MailboxDelta {
    pub fn apply_to(&self, settings: &mut Settings) -> Result<String, SyncError> {
        let config = self.profile.config.as_ref().ok_or(SyncError::Protocol)?;
        if let Some(reservation) = &self.reservation {
            if self.local_id.is_some()
                || reservation.revision != self.profile.revision
                || !reservation.matches(&self.profile)
            {
                return Err(SyncError::LocalMailboxConflict);
            }
            return reservation.install_in(settings, &self.app_password);
        }
        let id = self.local_id.as_deref().ok_or(SyncError::Protocol)?;
        config.install_in(settings, &self.app_password, Some(id))
    }
}

/// A safe native-to-portal outcome for one field or provider profile.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum SyncIssue {
    SettingConflict {
        local: PortableSetting,
        remote: VersionedSetting,
    },
    MailboxConflict {
        sync_id: String,
        email: String,
    },
    MailboxUnavailable {
        sync_id: String,
    },
    CredentialRequired {
        local_id: String,
    },
    UnsupportedCredential {
        local_id: String,
    },
    SignatureConflict {
        address: String,
    },
}

#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct DeviceDelta {
    /// Contains completed writes and converged fields. Acknowledge local deltas only
    /// after durable application before saving their baseline.
    pub state: DeviceState,
    pub settings: Vec<SettingDelta>,
    pub mailboxes: Vec<MailboxDelta>,
    pub signatures: Vec<SignatureDelta>,
    pub issues: Vec<SyncIssue>,
}

impl DeviceState {
    pub fn empty(scope: SyncScope) -> Self {
        Self {
            scope,
            settings: Vec::new(),
            mailboxes: Vec::new(),
            signatures: Vec::new(),
            signature_restores: Vec::new(),
            mailbox_reservations: Vec::new(),
            setting_guards: Vec::new(),
        }
    }

    pub fn accept_setting(&mut self, applied: VersionedSetting) {
        self.setting_guards
            .retain(|guard| guard.expected.key != applied.setting.key);
        self.settings
            .retain(|entry| entry.setting.key != applied.setting.key);
        self.settings.push(applied);
    }

    fn guard_setting(
        &mut self,
        expected: &PortableSetting,
        next: &VersionedSetting,
        blocked: bool,
    ) {
        self.setting_guards
            .retain(|g| g.expected.key != expected.key);
        self.setting_guards.push(SettingGuard {
            expected: expected.clone(),
            next: next.clone(),
            blocked,
        });
    }

    pub fn reject_setting(&mut self, key: SettingKey) {
        if let Some(guard) = self
            .setting_guards
            .iter_mut()
            .find(|g| g.expected.key == key)
        {
            guard.blocked = true;
        }
    }

    fn reserve_restore(
        &self,
        profile: &MailboxProfile,
        accounts: &[LocalAccount],
    ) -> Result<MailboxReservation, SyncError> {
        let config = profile
            .config
            .as_ref()
            .ok_or(SyncError::Protocol)?
            .normalized()?;
        let pending = self
            .mailbox_reservations
            .iter()
            .find(|r| r.sync_id == profile.sync_id);
        let local_id = match pending {
            Some(r) if r.matches(profile) => r.local_id.clone(),
            Some(_) => return Err(SyncError::LocalMailboxConflict),
            None => {
                nimbra_core::mail::new_account_id().map_err(|_| SyncError::LocalCredentialStore)?
            }
        };
        let reservation = MailboxReservation {
            sync_id: profile.sync_id.clone(),
            local_id,
            config,
            revision: profile.revision,
        };
        let occupied = reservation.occupied(accounts.iter().map(|a| {
            (
                a.local_id.as_str(),
                a.email.as_str(),
                a.password_mailbox
                    .as_ref()
                    .and_then(|c| c.normalized().ok()),
            )
        }))?;
        if (occupied && pending.is_none())
            || self
                .mailboxes
                .iter()
                .any(|l| l.local_id == reservation.local_id)
            || self
                .mailbox_reservations
                .iter()
                .any(|r| r.local_id == reservation.local_id && r.sync_id != reservation.sync_id)
        {
            return Err(SyncError::LocalMailboxConflict);
        }
        Ok(reservation)
    }

    pub fn suppress_local_mailboxes(&mut self, removed_local_ids: Vec<String>) {
        self.project_mailbox_removals(removed_local_ids, &HashMap::new());
    }

    pub fn project_mailbox_removals(
        &mut self,
        removed_local_ids: Vec<String>,
        pending_enrollments: &HashMap<String, String>,
    ) {
        let removed: BTreeSet<_> = removed_local_ids.into_iter().collect();
        for link in &mut self.mailboxes {
            if removed.contains(&link.local_id) {
                link.suppressed = true;
            }
        }
        for pending in std::mem::take(&mut self.mailbox_reservations) {
            if removed.contains(&pending.local_id) {
                self.accept_mailbox(MailboxLink {
                    sync_id: pending.sync_id,
                    local_id: pending.local_id,
                    revision: pending.revision,
                    suppressed: true,
                });
            } else {
                self.mailbox_reservations.push(pending);
            }
        }
        // The enrollment UUID is durable before the cloud write. The original
        // native ID may be gone, and an in-flight restore may have reserved a
        // different native ID for that same cloud UUID.
        for id in removed {
            if let Some(cloud) = pending_enrollments.get(&id) {
                let revision = self
                    .mailboxes
                    .iter()
                    .find(|l| l.sync_id == *cloud)
                    .map(|l| l.revision)
                    .or_else(|| {
                        self.mailbox_reservations
                            .iter()
                            .find(|r| r.sync_id == *cloud)
                            .map(|r| r.revision)
                    })
                    .unwrap_or(0);
                self.accept_mailbox(MailboxLink {
                    sync_id: cloud.clone(),
                    local_id: id,
                    revision,
                    suppressed: true,
                });
            }
        }
    }

    pub fn accept_mailbox(&mut self, applied: MailboxLink) {
        self.mailbox_reservations
            .retain(|r| r.sync_id != applied.sync_id);
        self.mailboxes
            .retain(|entry| entry.sync_id != applied.sync_id);
        self.mailboxes.push(applied);
    }

    pub fn accept_signatures(&mut self, applied: SignatureBaseline) {
        self.signature_restores
            .retain(|entry| entry.before.remote.address != applied.remote.address);
        self.signatures
            .retain(|entry| entry.remote.address != applied.remote.address);
        self.signatures.push(applied);
    }
}

/// Project installation-wide removal intent onto this profile. Keep the cloud
/// UUID suppressed even if its reserved native account never reached settings.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn suppress_device_mailboxes(
    mut state: DeviceState,
    removed_local_ids: Vec<String>,
) -> DeviceState {
    state.suppress_local_mailboxes(removed_local_ids);
    state
}

/// The host loads the enrollment journal from the same project and user as the
/// baseline. A first enrollment can commit before a baseline exists at all.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn project_mailbox_removals(
    scope: SyncScope,
    state: Option<DeviceState>,
    removed_local_ids: Vec<String>,
    pending_enrollments: HashMap<String, String>,
) -> Result<DeviceState, SyncError> {
    let mut state = match state {
        Some(state) if state.scope == scope => state,
        Some(_) => return Err(SyncError::ScopeMismatch),
        None => DeviceState::empty(scope),
    };
    state.project_mailbox_removals(removed_local_ids, &pending_enrollments);
    Ok(state)
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn acknowledge_device_signatures(
    mut state: DeviceState,
    applied: SignatureBaseline,
) -> DeviceState {
    state.accept_signatures(applied);
    state
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn encode_device_state(state: DeviceState) -> Result<String, SyncError> {
    serde_json::to_string(&state).map_err(|_| SyncError::InvalidInput)
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn decode_device_state(encoded: String) -> Result<DeviceState, SyncError> {
    serde_json::from_str(&encoded).map_err(|_| SyncError::InvalidInput)
}

impl SyncClient {
    /// Single-profile callers can explicitly seed absent cloud fields from this device.
    pub fn sync_device(
        &self,
        jwt: &str,
        request: DeviceRequest,
        credentials: Option<&dyn EnrollmentCredentials>,
    ) -> Result<DeviceDelta, SyncError> {
        self.plan_device(jwt, request, credentials, ProfileMode::SingleProfile, false)
    }

    fn plan_device(
        &self,
        jwt: &str,
        request: DeviceRequest,
        credentials: Option<&dyn EnrollmentCredentials>,
        mode: ProfileMode,
        resolve_conflicts: bool,
    ) -> Result<DeviceDelta, SyncError> {
        let snapshot = self.snapshot(jwt)?;
        let scope = SyncScope {
            project: self.endpoint.clone(),
            user_id: snapshot.user_id.clone(),
        };
        if scope.user_id != request.expected_user_id
            || request
                .state
                .as_ref()
                .is_some_and(|state| state.scope != scope)
        {
            return Err(SyncError::ScopeMismatch);
        }
        let mut delta = DeviceDelta {
            state: request
                .state
                .clone()
                .unwrap_or_else(|| DeviceState::empty(scope)),
            settings: Vec::new(),
            mailboxes: Vec::new(),
            signatures: Vec::new(),
            issues: Vec::new(),
        };

        if mode == ProfileMode::Restore {
            delta.state.settings.clear();
        }
        self.sync_preferences(
            jwt,
            &request,
            &snapshot.settings,
            &mut delta,
            mode,
            resolve_conflicts,
        )?;
        self.sync_mailboxes(jwt, &request, &snapshot.mailboxes, credentials, &mut delta)?;
        plan_signatures(self, jwt, &request, &snapshot.signatures, &mut delta, mode)?;
        Ok(delta)
    }

    fn sync_preferences(
        &self,
        jwt: &str,
        request: &DeviceRequest,
        remote: &[VersionedSetting],
        delta: &mut DeviceDelta,
        mode: ProfileMode,
        resolve_conflicts: bool,
    ) -> Result<(), SyncError> {
        let local: BTreeMap<_, _> = request
            .local
            .settings
            .iter()
            .map(|value| (value.key, value))
            .collect();
        let keys: BTreeSet<_> = request.setting_keys.iter().copied().collect();
        for key in keys {
            let local = local.get(&key).ok_or(SyncError::InvalidInput)?;
            let local = PortableSetting {
                key,
                value_json: local.wire_value()?.to_string(),
            };
            let remote = remote.iter().find(|entry| entry.setting.key == key);
            let target = || {
                remote.cloned().unwrap_or_else(|| VersionedSetting {
                    setting: key.read_from(&Settings::default()),
                    revision: 0,
                })
            };
            if let Some(guard) = delta
                .state
                .setting_guards
                .iter()
                .find(|g| g.expected.key == key)
            {
                let blocked =
                    guard.blocked || (guard.expected != local && guard.next.setting != local);
                let next = target();
                if blocked && !(resolve_conflicts && guard.blocked) {
                    delta.state.guard_setting(&local, &next, true);
                    delta.issues.push(SyncIssue::SettingConflict {
                        local,
                        remote: next,
                    });
                } else {
                    delta.state.guard_setting(&local, &next, blocked);
                    delta.settings.push(SettingDelta {
                        expected: local,
                        next,
                    });
                }
                continue;
            }
            let base = delta
                .state
                .settings
                .iter()
                .find(|entry| entry.setting.key == key);
            // An unobserved field could still hold another workspace's value. Plan
            // even an equal-value restore so the host guards the ownership transition.
            if mode != ProfileMode::SingleProfile && base.is_none() {
                let next = target();
                delta.state.guard_setting(&local, &next, false);
                delta.settings.push(SettingDelta {
                    expected: local,
                    next,
                });
                continue;
            }
            match preference_action(&local, remote, base) {
                PreferenceAction::Accept(remote) => delta.state.accept_setting(remote.clone()),
                PreferenceAction::Pull(remote) => {
                    let next = remote.clone();
                    if mode != ProfileMode::SingleProfile {
                        delta.state.guard_setting(&local, &next, false);
                    }
                    delta.settings.push(SettingDelta {
                        expected: local,
                        next,
                    });
                }
                PreferenceAction::Conflict(remote) => {
                    let remote = remote.clone();
                    if mode != ProfileMode::SingleProfile {
                        delta.state.guard_setting(&local, &remote, true);
                    }
                    delta
                        .issues
                        .push(SyncIssue::SettingConflict { local, remote })
                }
                PreferenceAction::Push(expected_revision) => {
                    let write = self.put_setting(jwt, &local, expected_revision)?;
                    if write.applied {
                        delta.state.accept_setting(VersionedSetting {
                            setting: local,
                            revision: write.revision,
                        });
                    } else if let Some(remote) = self
                        .snapshot(jwt)?
                        .settings
                        .into_iter()
                        .find(|entry| entry.setting.key == key)
                    {
                        if remote.setting == local {
                            delta.state.accept_setting(remote);
                        } else {
                            if mode != ProfileMode::SingleProfile {
                                delta.state.guard_setting(&local, &remote, true);
                            }
                            delta
                                .issues
                                .push(SyncIssue::SettingConflict { local, remote });
                        }
                    } else {
                        return Err(SyncError::Protocol);
                    }
                }
            }
        }
        Ok(())
    }

    fn sync_mailboxes(
        &self,
        jwt: &str,
        request: &DeviceRequest,
        remote: &[MailboxProfile],
        credentials: Option<&dyn EnrollmentCredentials>,
        delta: &mut DeviceDelta,
    ) -> Result<(), SyncError> {
        let accounts = &request.local.accounts;
        let mut uploaded = BTreeSet::new();
        for upload in &request.mailbox_uploads {
            let cloud_id = parse_id(&upload.sync_id)?.to_string();
            if !uploaded.insert(cloud_id.clone()) {
                return Err(SyncError::InvalidInput);
            }
            let account =
                find_account(accounts, &upload.local_id).ok_or(SyncError::InvalidInput)?;
            let Some(config) = &account.password_mailbox else {
                delta.issues.push(SyncIssue::UnsupportedCredential {
                    local_id: upload.local_id.clone(),
                });
                continue;
            };
            let config = config.normalized()?;
            if !config.email.eq_ignore_ascii_case(&account.email) || upload.expected_revision < 0 {
                return Err(SyncError::InvalidInput);
            }

            let profile = remote.iter().find(|profile| profile.sync_id == cloud_id);
            let link = delta
                .state
                .mailboxes
                .iter()
                .find(|entry| entry.sync_id == cloud_id);
            // An enrollment with the same pending UUID may already have committed
            // if the previous response or local bookkeeping was lost.
            if upload.expected_revision == 0
                && link.is_none()
                && profile.is_some_and(|profile| {
                    profile.revision == 1
                        && profile
                            .config
                            .as_ref()
                            .is_some_and(|existing| existing.same_mailbox(&config))
                })
            {
                delta.state.accept_mailbox(MailboxLink {
                    sync_id: cloud_id,
                    local_id: account.local_id.clone(),
                    revision: 1,
                    suppressed: false,
                });
                continue;
            }
            let valid = if upload.expected_revision == 0 {
                // Refuse to silently link an existing cloud profile by email or ID.
                link.is_none()
                    && !remote.iter().any(|row| {
                        row.sync_id == cloud_id
                            || row.config.as_ref().is_some_and(|existing| {
                                existing.email.eq_ignore_ascii_case(&config.email)
                            })
                    })
            } else {
                link.is_some_and(|link| {
                    !link.suppressed
                        && link.local_id == account.local_id
                        && link.revision == upload.expected_revision
                }) && profile.is_some_and(|profile| {
                    profile.revision == upload.expected_revision
                        && profile
                            .config
                            .as_ref()
                            .is_some_and(|existing| existing.same_mailbox(&config))
                })
            };
            if !valid {
                delta.issues.push(SyncIssue::MailboxConflict {
                    sync_id: cloud_id,
                    email: config.email,
                });
                continue;
            }
            let app_password = credentials
                .map(|source| source.app_password(account.local_id.clone()))
                .transpose()?
                .flatten();
            let Some(app_password) = app_password else {
                delta.issues.push(SyncIssue::CredentialRequired {
                    local_id: account.local_id.clone(),
                });
                continue;
            };
            let stored_config = profile
                .and_then(|profile| profile.config.as_ref())
                .unwrap_or(&config);
            let write = self.put_mailbox(
                jwt,
                &cloud_id,
                upload.expected_revision,
                stored_config,
                &app_password,
            )?;
            if write.applied {
                if upload.expected_revision > 0 {
                    // This device may still be connected with the previous password.
                    // Acknowledge the rotation only after native installation succeeds.
                    delta.mailboxes.push(MailboxDelta {
                        profile: MailboxProfile {
                            sync_id: cloud_id,
                            revision: write.revision,
                            config: Some(stored_config.clone()),
                        },
                        local_id: Some(account.local_id.clone()),
                        reservation: None,
                        app_password,
                    });
                } else {
                    delta.state.accept_mailbox(MailboxLink {
                        sync_id: cloud_id,
                        local_id: account.local_id.clone(),
                        revision: write.revision,
                        suppressed: false,
                    });
                }
            } else {
                delta.issues.push(SyncIssue::MailboxConflict {
                    sync_id: cloud_id,
                    email: config.email,
                });
            }
        }

        if !request.restore_mailboxes {
            return Ok(());
        }
        for profile in remote {
            if uploaded.contains(&profile.sync_id) {
                continue;
            }
            let link = delta
                .state
                .mailboxes
                .iter()
                .find(|link| link.sync_id == profile.sync_id);
            let Some(config) = &profile.config else {
                delta
                    .state
                    .mailbox_reservations
                    .retain(|r| r.sync_id != profile.sync_id);
                // Remote unenrollment is local detachment, never local mailbox deletion.
                if let Some(mut link) = link.cloned() {
                    link.suppressed = true;
                    link.revision = profile.revision;
                    delta.state.accept_mailbox(link);
                }
                continue;
            };
            let (local_id, reservation) = if let Some(link) = link {
                if link.suppressed || link.revision >= profile.revision {
                    continue;
                }
                let Some(account) = find_account(accounts, &link.local_id) else {
                    // Local sign-out must survive later credential rotations.
                    continue;
                };
                if !account
                    .password_mailbox
                    .as_ref()
                    .and_then(|local| local.normalized().ok())
                    .is_some_and(|local| local.same_mailbox(config))
                {
                    delta.issues.push(SyncIssue::MailboxConflict {
                        sync_id: profile.sync_id.clone(),
                        email: config.email.clone(),
                    });
                    continue;
                }
                (Some(account.local_id.clone()), None)
            } else {
                let reservation = match delta.state.reserve_restore(profile, accounts) {
                    Ok(reservation) => reservation,
                    Err(SyncError::LocalMailboxConflict) => {
                        delta.issues.push(SyncIssue::MailboxConflict {
                            sync_id: profile.sync_id.clone(),
                            email: config.email.clone(),
                        });
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                (None, Some(reservation))
            };

            match self.mailbox_credential(jwt, &profile.sync_id, profile.revision) {
                Ok(mut restored) => {
                    let password =
                        AppPassword::new(restored.app_password).map_err(|_| SyncError::Protocol)?;
                    if restored.user_id != delta.state.scope.user_id || restored.profile != *profile
                    {
                        return Err(SyncError::Protocol);
                    }
                    if let Some(pending) = &reservation {
                        // Both platform installers compare the delivered profile with
                        // the canonical configuration in the persisted reservation.
                        restored.profile.config = Some(pending.config.clone());
                        delta
                            .state
                            .mailbox_reservations
                            .retain(|r| r.sync_id != pending.sync_id);
                        delta.state.mailbox_reservations.push(pending.clone());
                    }
                    delta.mailboxes.push(MailboxDelta {
                        profile: restored.profile,
                        local_id,
                        reservation,
                        app_password: password,
                    });
                }
                Err(SyncError::MailboxChanged | SyncError::MailboxUnavailable) => {
                    delta.issues.push(SyncIssue::MailboxUnavailable {
                        sync_id: profile.sync_id.clone(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

fn find_account<'a>(accounts: &'a [LocalAccount], id: &str) -> Option<&'a LocalAccount> {
    accounts.iter().find(|account| account.local_id == id)
}

enum PreferenceAction<'a> {
    Accept(&'a VersionedSetting),
    Pull(&'a VersionedSetting),
    Push(i64),
    Conflict(&'a VersionedSetting),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum ProfileMode {
    SingleProfile,
    Restore,
    Track,
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl SyncClient {
    /// Pass only the last *settled* owner of the installation's live portable fields.
    /// A missing or interrupted owner restores each selected field before tracking edits.
    pub fn reconcile_device(
        &self,
        access_jwt: String,
        request: DeviceRequest,
        credentials: Option<Arc<dyn EnrollmentCredentials>>,
        applied_profile: Option<SyncScope>,
    ) -> Result<DeviceDelta, SyncError> {
        let mode = self.profile_mode(applied_profile, &request);
        self.plan_device(
            &zeroize::Zeroizing::new(access_jwt),
            request,
            credentials.as_deref(),
            mode,
            false,
        )
    }

    /// Explicit visible action choosing current workspace values for blocked fields.
    pub fn resolve_workspace_settings(
        &self,
        access_jwt: String,
        request: DeviceRequest,
        applied_profile: Option<SyncScope>,
    ) -> Result<DeviceDelta, SyncError> {
        if !request.mailbox_uploads.is_empty() {
            return Err(SyncError::InvalidInput);
        }
        let mode = self.profile_mode(applied_profile, &request);
        self.plan_device(
            &zeroize::Zeroizing::new(access_jwt),
            request,
            None,
            mode,
            true,
        )
    }
}

impl SyncClient {
    fn profile_mode(&self, applied: Option<SyncScope>, request: &DeviceRequest) -> ProfileMode {
        if applied.is_some_and(|scope| {
            scope.project == self.endpoint && scope.user_id == request.expected_user_id
        }) {
            ProfileMode::Track
        } else {
            ProfileMode::Restore
        }
    }
}

fn preference_action<'a>(
    local: &PortableSetting,
    remote: Option<&'a VersionedSetting>,
    base: Option<&'a VersionedSetting>,
) -> PreferenceAction<'a> {
    let Some(remote) = remote else {
        if let Some(base) = base.filter(|base| base.revision == 0 && base.setting == *local) {
            return PreferenceAction::Accept(base);
        }
        return PreferenceAction::Push(0);
    };
    if remote.setting == *local {
        return PreferenceAction::Accept(remote);
    }
    if let Some(base) = base {
        if base.setting == *local {
            return PreferenceAction::Pull(remote);
        }
        if base.revision == remote.revision && base.setting == remote.setting {
            return PreferenceAction::Push(remote.revision);
        }
    } else {
        // Joining this profile restores its saved choice on this device. The apply
        // guard still protects local edits made while the network request was running.
        return PreferenceAction::Pull(remote);
    }
    PreferenceAction::Conflict(remote)
}

/// Android's pinned Engine does not return server configuration or the shared
/// signature flag in UniFFI. Use the existing Engine's flushed settings snapshot
/// as read-only input. The SyncClient never opens, migrates or saves that file.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn device_local_from_settings_json(settings_json: String) -> Result<DeviceLocal, SyncError> {
    let settings =
        serde_json::from_str::<Settings>(&settings_json).map_err(|_| SyncError::InvalidInput)?;
    Ok(DeviceLocal::from_settings(&settings))
}
