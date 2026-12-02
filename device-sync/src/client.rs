use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::{Host, Url};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::mailbox::{AppPassword, MailboxConfig, MailboxProfile};
use crate::preferences::{PortableSetting, SettingKey, VersionedSetting};
use crate::signatures::VersionedSignatures;
use crate::{
    SyncError,
    orchestration::{DeviceDelta, DeviceRequest, EnrollmentCredentials},
};

/// Configure this with the project's trusted native build configuration.
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SyncConfig {
    pub endpoint: String,
    pub publishable_key: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SyncSnapshot {
    pub user_id: String,
    pub settings: Vec<VersionedSetting>,
    pub mailboxes: Vec<MailboxProfile>,
    pub signatures: Vec<VersionedSignatures>,
}

#[derive(Deserialize)]
struct WireSnapshot {
    user_id: String,
    settings: Vec<WireSetting>,
    mailboxes: Vec<MailboxProfile>,
    signatures: Vec<VersionedSignatures>,
}

#[derive(Deserialize)]
struct WireSetting {
    key: SettingKey,
    value: Value,
    revision: i64,
}

/// A rejected write reports the current revision, or zero if the row is absent.
/// The caller can reconcile the actual value before choosing to retry.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct WriteOutcome {
    pub applied: bool,
    pub revision: i64,
}

// The published native call shape carries its device request by value.
#[allow(clippy::large_enum_variant)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum SyncOperation {
    Snapshot,
    /// Single-profile seeding. Workspace hosts that support sign-out or switching
    /// users/projects must call SyncClient.reconcile_device with their settled owner.
    SyncDevice {
        request: DeviceRequest,
        credentials: Option<Arc<dyn EnrollmentCredentials>>,
    },
    PutSetting {
        setting: PortableSetting,
        expected_revision: i64,
    },
    /// Use only after explicit user consent to upload this app-specific password.
    PutAppPasswordMailbox {
        sync_id: String,
        expected_revision: i64,
        config: MailboxConfig,
        app_password: Arc<AppPassword>,
    },
    RemoveMailbox {
        sync_id: String,
        expected_revision: i64,
    },
    MailboxCredential {
        sync_id: String,
        expected_revision: i64,
    },
}

#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum SyncResult {
    Snapshot {
        snapshot: SyncSnapshot,
    },
    Device {
        delta: DeviceDelta,
    },
    Write {
        outcome: WriteOutcome,
    },
    /// Native-only. Never pass this result to a WebView or frontend logger.
    Credential {
        user_id: String,
        profile: MailboxProfile,
        app_password: Arc<AppPassword>,
    },
}

#[derive(Deserialize)]
pub(crate) struct WireCredential {
    pub user_id: String,
    pub profile: MailboxProfile,
    pub app_password: String,
}

/// Stateless with respect to Auth. The platform supplies the portal's current JWT.
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct SyncClient {
    pub(crate) endpoint: String,
    publishable_key: String,
    agent: ureq::Agent,
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl SyncClient {
    #[cfg_attr(feature = "uniffi", uniffi::constructor)]
    pub fn new(config: SyncConfig) -> Result<Arc<Self>, SyncError> {
        let endpoint = Url::parse(&config.endpoint).map_err(|_| SyncError::InvalidConfiguration)?;
        let local = match endpoint.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain(domain)) => domain == "localhost",
            None => false,
        };
        let allowed_scheme = endpoint.scheme() == "https"
            || cfg!(debug_assertions) && local && endpoint.scheme() == "http";
        if !allowed_scheme
            || endpoint.host().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.path() != "/"
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !is_publishable_key(&config.publishable_key)
        {
            return Err(SyncError::InvalidConfiguration);
        }
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build();
        Ok(Arc::new(Self {
            endpoint: endpoint.origin().ascii_serialization(),
            publishable_key: config.publishable_key,
            agent,
        }))
    }

    /// Call on the platform worker. Only the platform serializes or forwards safe summaries.
    pub fn run(
        &self,
        access_jwt: String,
        operation: SyncOperation,
    ) -> Result<SyncResult, SyncError> {
        let jwt = Zeroizing::new(access_jwt);
        match operation {
            SyncOperation::Snapshot => Ok(SyncResult::Snapshot {
                snapshot: self.snapshot(&jwt)?,
            }),
            SyncOperation::SyncDevice {
                request,
                credentials,
            } => Ok(SyncResult::Device {
                delta: self.sync_device(&jwt, request, credentials.as_deref())?,
            }),
            SyncOperation::PutSetting {
                setting,
                expected_revision,
            } => Ok(SyncResult::Write {
                outcome: self.put_setting(&jwt, &setting, expected_revision)?,
            }),
            SyncOperation::PutAppPasswordMailbox {
                sync_id,
                expected_revision,
                config,
                app_password,
            } => Ok(SyncResult::Write {
                outcome: self.put_mailbox(
                    &jwt,
                    &sync_id,
                    expected_revision,
                    &config,
                    &app_password,
                )?,
            }),
            SyncOperation::RemoveMailbox {
                sync_id,
                expected_revision,
            } => Ok(SyncResult::Write {
                outcome: self.remove_mailbox(&jwt, &sync_id, expected_revision)?,
            }),
            SyncOperation::MailboxCredential {
                sync_id,
                expected_revision,
            } => {
                let restored = self.mailbox_credential(&jwt, &sync_id, expected_revision)?;
                Ok(SyncResult::Credential {
                    user_id: restored.user_id,
                    profile: restored.profile,
                    app_password: AppPassword::new(restored.app_password)
                        .map_err(|_| SyncError::Protocol)?,
                })
            }
        }
    }
}

impl SyncClient {
    pub fn snapshot(&self, jwt: &str) -> Result<SyncSnapshot, SyncError> {
        let wire: WireSnapshot = self.rpc(jwt, "device_sync_snapshot", &json!({}))?;
        let settings = wire
            .settings
            .into_iter()
            .map(|wire| {
                let setting = PortableSetting {
                    key: wire.key,
                    value_json: wire.value.to_string(),
                };
                setting.wire_value().map_err(|_| SyncError::Protocol)?;
                if wire.revision <= 0 {
                    return Err(SyncError::Protocol);
                }
                Ok(VersionedSetting {
                    setting,
                    revision: wire.revision,
                })
            })
            .collect::<Result<_, _>>()?;
        for profile in &wire.mailboxes {
            validate_profile(profile)?;
        }
        for signatures in &wire.signatures {
            signatures.validate()?;
        }
        Uuid::parse_str(&wire.user_id).map_err(|_| SyncError::Protocol)?;
        Ok(SyncSnapshot {
            user_id: wire.user_id,
            settings,
            mailboxes: wire.mailboxes,
            signatures: wire.signatures,
        })
    }

    pub(crate) fn put_setting(
        &self,
        jwt: &str,
        setting: &PortableSetting,
        expected_revision: i64,
    ) -> Result<WriteOutcome, SyncError> {
        validate_revision(expected_revision, 0)?;
        self.rpc(
            jwt,
            "device_sync_put_setting",
            &json!({
                "p_key": setting.key,
                "p_value": setting.wire_value()?,
                "p_expected": expected_revision,
                "p_operation": Uuid::new_v4(),
            }),
        )
    }

    pub(crate) fn put_mailbox(
        &self,
        jwt: &str,
        sync_id: &str,
        expected_revision: i64,
        config: &MailboxConfig,
        app_password: &AppPassword,
    ) -> Result<WriteOutcome, SyncError> {
        #[derive(Serialize)]
        struct PutMailbox<'a> {
            p_id: Uuid,
            p_expected: i64,
            p_operation: Uuid,
            p_config: MailboxConfig,
            p_app_password: &'a str,
        }
        validate_revision(expected_revision, 0)?;
        self.rpc(
            jwt,
            "device_sync_put_mailbox",
            &PutMailbox {
                p_id: parse_id(sync_id)?,
                p_expected: expected_revision,
                p_operation: Uuid::new_v4(),
                p_config: config.normalized()?,
                p_app_password: app_password.as_str(),
            },
        )
    }

    pub(crate) fn remove_mailbox(
        &self,
        jwt: &str,
        sync_id: &str,
        expected_revision: i64,
    ) -> Result<WriteOutcome, SyncError> {
        validate_revision(expected_revision, 1)?;
        self.rpc(
            jwt,
            "device_sync_remove_mailbox",
            &json!({
                "p_id": parse_id(sync_id)?,
                "p_expected": expected_revision,
                "p_operation": Uuid::new_v4(),
            }),
        )
    }

    pub(crate) fn mailbox_credential(
        &self,
        jwt: &str,
        sync_id: &str,
        expected_revision: i64,
    ) -> Result<WireCredential, SyncError> {
        validate_revision(expected_revision, 1)?;
        let id = parse_id(sync_id)?;
        let mut credential: WireCredential = self.rpc(
            jwt,
            "device_sync_mailbox_credential",
            &json!({
                "p_id": id,
                "p_expected": expected_revision,
            }),
        )?;
        if validate_profile(&credential.profile).is_err()
            || credential.profile.sync_id != id.to_string()
            || credential.profile.revision != expected_revision
            || credential.profile.config.is_none()
            || Uuid::parse_str(&credential.user_id).is_err()
        {
            use zeroize::Zeroize as _;
            credential.app_password.zeroize();
            return Err(SyncError::Protocol);
        }
        Ok(credential)
    }

    pub(crate) fn rpc<T: DeserializeOwned>(
        &self,
        jwt: &str,
        name: &str,
        body: &impl Serialize,
    ) -> Result<T, SyncError> {
        if jwt.len() > 16_384 || !is_jwt(jwt) {
            return Err(SyncError::SignInRequired);
        }
        let body = Zeroizing::new(serde_json::to_vec(body).map_err(|_| SyncError::InvalidInput)?);
        let auth = Zeroizing::new(format!("Bearer {jwt}"));
        let url = format!("{}/rest/v1/rpc/{name}", self.endpoint);

        let attempt = || -> Result<T, (SyncError, bool)> {
            let response = self
                .agent
                .post(&url)
                .set("apikey", &self.publishable_key)
                .set("Authorization", &auth)
                .set("Content-Type", "application/json")
                .send_bytes(&body);
            let response = match response {
                Ok(response) if response.status() == 200 => response,
                Ok(_) => return Err((SyncError::Protocol, false)),
                Err(ureq::Error::Transport(_)) => return Err((SyncError::Transport, true)),
                Err(ureq::Error::Status(status, response)) => {
                    return Err((rpc_error(status, response), (502..=504).contains(&status)));
                }
            };
            const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
            let mut bytes = Zeroizing::new(Vec::new());
            response
                .into_reader()
                .take(MAX_RESPONSE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| (SyncError::Transport, true))?;
            if bytes.len() as u64 > MAX_RESPONSE_BYTES {
                return Err((SyncError::Protocol, false));
            }
            serde_json::from_slice(&bytes).map_err(|_| (SyncError::Protocol, false))
        };

        // Reuse the exact request and operation ID if a response was lost after a commit.
        match attempt() {
            Err((_, true)) => attempt().map_err(|(error, _)| error),
            result => result.map_err(|(error, _)| error),
        }
    }
}

fn rpc_error(status: u16, response: ureq::Response) -> SyncError {
    #[derive(Deserialize)]
    struct ErrorCode {
        code: String,
    }
    match status {
        401 => SyncError::SignInRequired,
        403 => SyncError::Forbidden,
        429 | 500..=599 => SyncError::Service,
        _ => {
            // PostgREST errors may contain SQL context. Retain only known, safe codes.
            let error: Result<ErrorCode, _> =
                serde_json::from_reader(response.into_reader().take(8192));
            match error.as_ref().map(|error| error.code.as_str()) {
                Ok("NS001") => SyncError::DuplicateMailbox,
                Ok("NS002") => SyncError::MailboxConfigurationChanged,
                Ok("NS003") => SyncError::MailboxChanged,
                Ok("NS004") => SyncError::MailboxUnavailable,
                Ok("22023") | Ok("22P02") => SyncError::InvalidInput,
                _ => SyncError::Protocol,
            }
        }
    }
}

fn validate_profile(profile: &MailboxProfile) -> Result<(), SyncError> {
    parse_id(&profile.sync_id).map_err(|_| SyncError::Protocol)?;
    if profile.revision <= 0 {
        return Err(SyncError::Protocol);
    }
    if let Some(config) = &profile.config {
        config.normalized().map_err(|_| SyncError::Protocol)?;
    }
    Ok(())
}

pub(crate) fn parse_id(id: &str) -> Result<Uuid, SyncError> {
    Uuid::parse_str(id).map_err(|_| SyncError::InvalidInput)
}

fn validate_revision(revision: i64, min: i64) -> Result<(), SyncError> {
    if (min..i64::MAX).contains(&revision) {
        Ok(())
    } else {
        Err(SyncError::InvalidInput)
    }
}

fn is_publishable_key(key: &str) -> bool {
    if key.len() > 4096 {
        return false;
    }
    if let Some(tail) = key.strip_prefix("sb_publishable_") {
        return !tail.is_empty() && token_segment(tail);
    }
    // Local Supabase stacks may still supply a legacy anon JWT as the public API key.
    let payload = key.split('.').nth(1);
    is_jwt(key)
        && payload
            .and_then(|part| {
                base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(part)
                    .ok()
            })
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|claims| claims.get("role").and_then(Value::as_str) == Some("anon"))
}

fn is_jwt(token: &str) -> bool {
    let mut parts = token.split('.');
    parts
        .by_ref()
        .take(3)
        .filter(|part| token_segment(part))
        .count()
        == 3
        && parts.next().is_none()
}

fn token_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}
