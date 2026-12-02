//! Windows profile paths and WebView2 configuration.

use std::path::Path;

use anyhow::{Context as _, Result};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{HSTRING, w};

pub static TRACE_EDITOR: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("NIMBRA_TRACE_EDITOR").is_some());

pub fn trace_editor(stage: impl std::fmt::Display) {
    if *TRACE_EDITOR {
        eprintln!("Windows editor: {stage}");
    }
}

// A data URL can contain the entire document. Only these labels belong in the smoke log.
pub fn editor_location(url: &str) -> &'static str {
    if url == "about:blank" {
        "about:blank"
    } else if url.starts_with("data:") {
        "data"
    } else {
        "other"
    }
}

pub fn initialize() -> Result<()> {
    if *TRACE_EDITOR {
        match wry::webview_version() {
            Ok(version) => trace_editor(format_args!("WebView2 runtime {version}")),
            Err(error) => trace_editor(format_args!("WebView2 runtime lookup failed: {error}")),
        }
    }
    let local = dirs::data_local_dir().context("Windows could not locate Local AppData")?;
    set_paths(&local.join("Nimbra"))
}

fn set_paths(data: &Path) -> Result<()> {
    let cache = data.join("Cache");
    std::fs::create_dir_all(&cache).context("Creating the Nimbra data and cache folders")?;
    nimbra_core::paths::set(data, &cache)
}

pub fn show_startup_error(error: &anyhow::Error) {
    let message = HSTRING::from(format!("Nimbra could not start.\n\n{error:#}"));
    // SAFETY: the UTF-16 strings live for the duration of this synchronous call.
    unsafe { MessageBoxW(None, &message, w!("Nimbra"), MB_OK | MB_ICONERROR) };
}

pub fn webview_context() -> Option<wry::WebContext> {
    let cache = nimbra_core::paths::cache_dir()?;
    Some(wry::WebContext::new(Some(cache.join("WebView2"))))
}

pub fn webview_builder(context: &mut wry::WebContext) -> wry::WebViewBuilder<'_> {
    use wry::WebViewBuilderExtWindows as _;
    // Override wry's defaults, which turn off WebView2 SmartScreen protection.
    wry::WebViewBuilder::new_with_web_context(context).with_additional_browser_args("")
}

/// Completes the core's attachment name rules with Windows file name restrictions.
pub fn attachment_name(name: &str) -> String {
    let name = name.replace(['<', '>', '"', '|', '?', '*'], "_");
    let name = name.trim_end_matches([' ', '.']);
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_ascii_uppercase();
    let device = matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || matches!(
        upper
            .strip_prefix("COM")
            .or_else(|| upper.strip_prefix("LPT")),
        Some("0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    );
    if name.is_empty() {
        "attachment".into()
    } else if device {
        format!("_{name}")
    } else {
        name.into()
    }
}

/// Marks an attachment as downloaded for Windows and the application that opens it.
pub fn mark_download(path: &Path) -> std::io::Result<()> {
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nimbra_core::{
        mail,
        mailstore::MailStore,
        servers, settings,
        store::{self, Store},
    };

    #[test]
    fn attachment_names_avoid_devices_and_win32_normalization() {
        assert_eq!(attachment_name("aUx.jpg"), "_aUx.jpg");
        assert_eq!(attachment_name("COM¹ .txt"), "_COM¹ .txt");
        assert_eq!(attachment_name("Agenda?.pdf. "), "Agenda_.pdf");
        assert_eq!(attachment_name(". "), "attachment");
        assert_eq!(attachment_name("plan.pdf"), "plan.pdf");
    }

    #[test]
    fn windows_paths_credentials_and_encrypted_store_round_trip() -> Result<()> {
        let account = mail::new_account_id()?;
        let data = std::env::temp_dir().join(format!("nimbra-windows-test-{account}"));
        struct Cleanup<'a>(&'a str, &'a Path);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                servers::forget_password(self.0);
                store::wipe(self.0);
                let _ = std::fs::remove_dir_all(self.1);
            }
        }
        set_paths(&data)?;
        let _cleanup = Cleanup(&account, &data);
        assert_eq!(nimbra_core::paths::data_dir(), Some(data.as_path()));
        assert_eq!(
            nimbra_core::paths::cache_dir(),
            Some(data.join("Cache").as_path())
        );
        assert_eq!(
            crate::system::data_file("window.json"),
            Some(data.join("window.json"))
        );

        let mut settings = settings::load();
        settings.check_every = 60;
        settings::save(&settings)?;
        assert!(settings::flush());
        assert!(data.join("settings.json").is_file());
        assert_eq!(settings::load().check_every, 60);

        const VALUE: &str = "fixture for Windows Credential Manager";
        servers::store_password(&account, VALUE)?;
        assert_eq!(servers::stored_password(&account)?.as_deref(), Some(VALUE));
        let store = Store::open(&account)?;
        store.save("windows-smoke", &VALUE)?;
        drop(store);

        let store = Store::open(&account)?;
        assert_eq!(
            store.load::<String>("windows-smoke").as_deref(),
            Some(VALUE)
        );
        let db = MailStore::for_store(&store)?;
        assert!(db.path().starts_with(&data));
        let cipher = db.read(|conn| {
            Ok(conn.query_row("PRAGMA cipher_version", [], |row| row.get::<_, String>(0))?)
        })?;
        assert!(!cipher.is_empty());
        db.close();
        assert!(!std::fs::read(db.path())?.starts_with(b"SQLite format 3\0"));
        Ok(())
    }
}
