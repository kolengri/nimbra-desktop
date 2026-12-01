use nimbra_core::settings::Settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SyncError;

/// One portable preference. Each key has an independent revision.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum SettingKey {
    Theme,
    OriginalView,
    LoadImages,
    DarkEmails,
    NewestFirst,
    SubjectOwnLine,
    MarkRead,
    UndoSend,
    QuoteReplies,
    ReaderText,
}

/// The value is a JSON scalar. Its type and range are fixed by the key.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct PortableSetting {
    pub key: SettingKey,
    pub value_json: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct VersionedSetting {
    pub setting: PortableSetting,
    pub revision: i64,
}

impl SettingKey {
    pub const ALL: [Self; 10] = [
        Self::Theme,
        Self::OriginalView,
        Self::LoadImages,
        Self::DarkEmails,
        Self::NewestFirst,
        Self::SubjectOwnLine,
        Self::MarkRead,
        Self::UndoSend,
        Self::QuoteReplies,
        Self::ReaderText,
    ];

    /// Read a specific setting from the platform's own settings instance.
    pub fn read_from(self, settings: &Settings) -> PortableSetting {
        let value_json = match self {
            Self::Theme => serde_json::to_string(&settings.theme),
            Self::OriginalView => serde_json::to_string(&settings.original_view),
            Self::LoadImages => serde_json::to_string(&settings.load_images),
            Self::DarkEmails => serde_json::to_string(&settings.dark_emails),
            Self::NewestFirst => serde_json::to_string(&settings.newest_first),
            Self::SubjectOwnLine => serde_json::to_string(&settings.subject_own_line),
            Self::MarkRead => serde_json::to_string(&settings.mark_read),
            Self::UndoSend => serde_json::to_string(&settings.undo_send),
            Self::QuoteReplies => serde_json::to_string(&settings.quote_replies),
            Self::ReaderText => serde_json::to_string(&settings.reader_text),
        }
        .expect("serialization of a core preference scalar");
        PortableSetting {
            key: self,
            value_json,
        }
    }
}

impl PortableSetting {
    /// Apply only this selected preference to the current in-memory instance.
    /// The caller owns consent, reconciliation, saving, and UI notifications.
    pub fn apply_to(&self, settings: &mut Settings) -> Result<(), SyncError> {
        fn parse<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, SyncError> {
            serde_json::from_str(value).map_err(|_| SyncError::InvalidInput)
        }

        let value = self.value_json.as_str();
        match self.key {
            SettingKey::Theme => settings.theme = parse(value)?,
            SettingKey::OriginalView => settings.original_view = parse(value)?,
            SettingKey::LoadImages => settings.load_images = parse(value)?,
            SettingKey::DarkEmails => settings.dark_emails = parse(value)?,
            SettingKey::NewestFirst => settings.newest_first = parse(value)?,
            SettingKey::SubjectOwnLine => settings.subject_own_line = parse(value)?,
            SettingKey::MarkRead => settings.mark_read = parse(value)?,
            SettingKey::UndoSend => {
                let seconds = parse(value)?;
                if seconds > 60 {
                    return Err(SyncError::InvalidInput);
                }
                settings.undo_send = seconds;
            }
            SettingKey::QuoteReplies => settings.quote_replies = parse(value)?,
            SettingKey::ReaderText => settings.reader_text = parse(value)?,
        }
        Ok(())
    }

    pub(crate) fn wire_value(&self) -> Result<Value, SyncError> {
        if self.value_json.len() > 64 {
            return Err(SyncError::InvalidInput);
        }
        self.apply_to(&mut Settings::default())?;
        serde_json::from_str(&self.value_json).map_err(|_| SyncError::InvalidInput)
    }
}
