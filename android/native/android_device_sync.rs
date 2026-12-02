//! Android's device-workspace projection and atomic settings updates.

use nimbra_core::{
    accounts, mail, servers, settings, settings::AccountRef, settings::Settings, signature,
};
use serde_json::{Value, json};

use super::{Engine, kind_of, locked};
use crate::error::{NimbraError, Result};
use crate::types::{AccountKind, MailServers};

const PORTABLE_KEYS: &[&str] = &[
    "theme",
    "original_view",
    "load_images",
    "dark_emails",
    "newest_first",
    "subject_own_line",
    "mark_read",
    "undo_send",
    "quote_replies",
    "reader_text",
];

#[uniffi::export]
impl Engine {
    /// The caller durably records this ID and the verified restore grant before entry.
    /// Store the password first. A visible, durable account is the commit point.
    pub fn android_sync_install_reserved_imap(
        &self,
        account_id: String,
        email: String,
        servers: MailServers,
        password: String,
    ) -> Result<()> {
        if account_id.is_empty() || !mail::is_account_id(&account_id) || !mail::is_address(&email) {
            return Err(invalid());
        }
        let available = |live: &Settings| {
            !live
                .accounts
                .iter()
                .any(|a| a.id == account_id || a.email.eq_ignore_ascii_case(&email))
        };
        if !available(&locked(&self.settings)) {
            return Err(invalid());
        }
        let servers = servers::Servers::from(&servers);
        servers.check().map_err(|_| invalid())?;
        let password = servers.normalize_password(&password);
        if password.is_empty() {
            return Err(invalid());
        }
        accounts::check_password(&servers, &password)?;
        let mut live = locked(&self.settings);
        if !available(&live) {
            return Err(invalid());
        }
        let mut staged = live.clone();
        servers::store_password(&account_id, &password)?;
        staged.accounts.push(AccountRef {
            id: account_id,
            email,
            servers: Some(servers),
            oauth: None,
        });
        settings::save_device_transaction(&staged)?;
        *live = staged;
        Ok(())
    }

    /// Validate the explicitly retyped credential against both servers without changing
    /// the device's password or connected mail clients. Return the checked wire value.
    pub fn android_sync_verify_enrollment(
        &self,
        account_id: String,
        expected_email: String,
        expected_servers: MailServers,
        typed: String,
    ) -> Result<String> {
        let account = self.account(&account_id)?.ok_or_else(invalid)?;
        if kind_of(&account) != AccountKind::Imap
            || !account.email.eq_ignore_ascii_case(&expected_email)
        {
            return Err(invalid());
        }
        let servers = account.servers.ok_or_else(invalid)?;
        if servers != nimbra_core::servers::Servers::from(&expected_servers) {
            return Err(invalid());
        }
        servers.check().map_err(|_| invalid())?;
        let password = servers.normalize_password(&typed);
        if password.trim().is_empty() || password.chars().any(char::is_control) {
            return Err(invalid());
        }
        nimbra_core::accounts::check_password(&servers, &password)?;
        Ok(password)
    }

    pub fn android_sync_settings(&self) -> Result<String> {
        let values = serde_json::to_value(&*locked(&self.settings)).map_err(|_| invalid())?;
        let values = PORTABLE_KEYS
            .iter()
            .map(|&key| (key.to_owned(), values[key].clone()));
        encode(Value::Object(values.collect()))
    }

    pub fn android_sync_apply_settings(&self, expected: String, next: String) -> Result<bool> {
        let expected = decode(&expected)?;
        let next = decode(&next)?;
        let before = expected.as_object().ok_or_else(invalid)?;
        let after = next.as_object().ok_or_else(invalid)?;
        if before.keys().ne(after.keys())
            || after
                .keys()
                .any(|key| !PORTABLE_KEYS.contains(&key.as_str()))
        {
            return Err(invalid());
        }
        let mut live = locked(&self.settings);
        let mut values = serde_json::to_value(&*live).map_err(|_| invalid())?;
        for (key, value) in after {
            if values[key] != before[key] && values[key] != *value {
                return Ok(false);
            }
            values[key] = value.clone();
        }
        let staged: Settings = serde_json::from_value(values).map_err(|_| invalid())?;
        if staged.undo_send > 60 {
            return Err(invalid());
        }
        settings::save_device_transaction(&staged)?;
        *live = staged;
        Ok(true)
    }

    pub fn android_sync_imap_servers(&self, account_id: String) -> Option<MailServers> {
        let live = locked(&self.settings);
        let account = live
            .accounts
            .iter()
            .find(|account| account.id == account_id)?;
        if kind_of(account) != AccountKind::Imap {
            return None;
        }
        account.servers.as_ref().map(MailServers::from)
    }

    pub fn android_sync_broker_account_ids(&self) -> Vec<String> {
        locked(&self.brokered).keys().cloned().collect()
    }

    pub fn android_sync_flush_settings(&self) -> Result<()> {
        settings::save_device_transaction(&locked(&self.settings))?;
        Ok(())
    }

    pub fn android_sync_signatures(&self, account_id: String) -> Result<String> {
        encode(signature_set(&locked(&self.settings), &account_id))
    }

    /// Commits an entire account-owned signature delta, or leaves the old set intact.
    pub fn android_sync_apply_signatures(&self, request: String) -> Result<Option<String>> {
        let request = decode(&request)?;
        let address = string(&request, "address")?;
        let expected_id = request["expected_account_id"].as_str();
        let brokered = locked(&self.brokered);
        let mut live = locked(&self.settings);
        let mut candidates = live.accounts.iter().filter(|account| {
            expected_id.is_none_or(|id| id == account.id)
                && account.email.eq_ignore_ascii_case(address)
                && (!nimbra_core::broker::is_linked(account) || brokered.contains_key(&account.id))
        });
        let Some(account) = candidates.next() else {
            return Ok(None);
        };
        let account_id = account.id.clone();
        if candidates.next().is_some()
            || signature_set(&live, &account_id) != request["expected_local"]
        {
            return Ok(None);
        }
        let mut staged = live.clone();
        let mut links = request["links"].as_array().ok_or_else(invalid)?.clone();
        for edit in request["edits"].as_array().ok_or_else(invalid)? {
            match string(edit, "type")? {
                "remove" => {
                    let id = string(edit, "local_id")?;
                    if !owns_signature(&staged, &account_id, id) {
                        return Err(invalid());
                    }
                    staged.delete_signature(id);
                }
                "update" => {
                    let id = string(edit, "local_id")?;
                    update_signature(&mut staged, &account_id, id, edit)?;
                }
                "add" => {
                    let cloud_id = string(edit, "cloud_id")?;
                    let id = string(edit, "local_id")?;
                    if id.len() != 12 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    {
                        return Err(invalid());
                    }
                    if staged.signature(id).is_some() {
                        return Ok(None);
                    }
                    staged.add_signature(&account_id).ok_or_else(invalid)?;
                    staged.signatures.last_mut().ok_or_else(invalid)?.id = id.to_owned();
                    update_signature(&mut staged, &account_id, id, edit)?;
                    links.push(json!({"cloud_id": cloud_id, "local_id": id, "managed": true}));
                }
                _ => return Err(invalid()),
            }
        }
        if request["set_default"].as_bool().ok_or_else(invalid)? {
            let default = if let Some(cloud_id) = request["default_cloud_id"].as_str() {
                let link = links
                    .iter()
                    .find(|link| link["cloud_id"] == cloud_id)
                    .ok_or_else(invalid)?;
                let id = string(link, "local_id")?;
                if !owns_signature(&staged, &account_id, id) {
                    return Err(invalid());
                }
                Some(id)
            } else {
                None
            };
            staged.set_default_signature(&account_id, default);
        }
        let result = encode(json!({
            "account_id": account_id,
            "local": signature_set(&staged, &account_id),
            "links": links,
        }))?;
        settings::save_device_transaction(&staged)?;
        *live = staged;
        Ok(Some(result))
    }
}

fn signature_set(settings: &Settings, account: &str) -> Value {
    let items: Vec<_> = settings
        .signatures
        .iter()
        .filter(|item| item.account == account && !item.shared)
        .map(|item| json!({"id": item.id, "name": item.name, "html": item.html}))
        .collect();
    let default = settings
        .default_signature(account)
        .filter(|item| !item.shared);
    json!({"items": items, "default_id": default.map(|item| &item.id)})
}

fn owns_signature(settings: &Settings, account: &str, id: &str) -> bool {
    settings
        .signature(id)
        .is_some_and(|item| item.account == account && !item.shared)
}

fn update_signature(settings: &mut Settings, account: &str, id: &str, edit: &Value) -> Result<()> {
    let item = settings
        .signatures
        .iter_mut()
        .find(|item| item.id == id && item.account == account && !item.shared)
        .ok_or_else(invalid)?;
    item.name = signature::clean_name(string(edit, "name")?.trim());
    item.html = signature::clean(string(edit, "html")?);
    Ok(())
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key].as_str().ok_or_else(invalid)
}

fn invalid() -> NimbraError {
    NimbraError::invalid("Invalid Android device settings.")
}

fn decode(value: &str) -> Result<Value> {
    serde_json::from_str(value).map_err(|_| invalid())
}

fn encode(value: Value) -> Result<String> {
    serde_json::to_string(&value).map_err(|_| invalid())
}
