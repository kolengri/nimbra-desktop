//! The app's icon in the Dock: the default (the bundle's own, from `assets/AppIcon.icon`)
//! or one of the alternates picked in Settings › Appearance. An alternate is the Dock icon
//! while Nimbra runs, and the Dock tile plug-in (macos/DockTile) keeps it there while it is
//! closed; Finder shows the bundle's own (changing that would mean writing into the signed
//! app). The choice is kept next to the window's frame and put back at launch.
//!
//! The alternates are designed in Figma (🎨 Brand · App icon › Alternate app icons). Each
//! is an Icon Composer document, `assets/app-icons/<key>.icon`, made from the default's
//! layers, rendered to a 512 px PNG with the Dock's margin by `scripts/app-icons.py`.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

/// An icon to choose: its key (kept in `app-icon.json`), its name, its picture for the
/// Dock (none for the default, the bundle's own) and the one Settings shows.
pub struct Choice {
    pub key: &'static str,
    pub name: &'static str,
    png: Option<&'static [u8]>,
    thumb: &'static [u8],
}

macro_rules! alternate {
    ($key:literal, $name:literal) => {
        Choice {
            key: $key,
            name: $name,
            png: Some(include_bytes!(concat!(
                "../assets/app-icons/",
                $key,
                ".png"
            ))),
            thumb: include_bytes!(concat!("../assets/app-icons/thumbs/", $key, ".png")),
        }
    };
}

/// Every icon, the default first, in the order Settings shows them.
pub const CHOICES: [Choice; 12] = [
    Choice {
        key: DEFAULT,
        name: "Nimbra",
        png: None,
        thumb: include_bytes!("../assets/app-icons/thumbs/nimbra.png"),
    },
    alternate!("daybreak", "Daybreak"),
    alternate!("borealis", "Borealis"),
    alternate!("ember", "Ember"),
    alternate!("tide", "Tide"),
    alternate!("graphite", "Graphite"),
    alternate!("paper", "Paper"),
    alternate!("full-moon", "Full Moon"),
    alternate!("synthwave", "Synthwave"),
    alternate!("sakura", "Sakura"),
    alternate!("spectrum", "Spectrum"),
    alternate!("luxe", "Luxe"),
];

pub const DEFAULT: &str = "nimbra";

/// The size Settings shows an icon at, in points: its thumbnail is made for it at 2x, so
/// it is never shrunk (a picture shrunk a lot is drawn with jagged edges).
pub const THUMB: f32 = 64.;

/// The thumbnails, made once; the default's dark one after them.
static THUMBS: LazyLock<Vec<Arc<gpui::Image>>> = LazyLock::new(|| {
    CHOICES
        .iter()
        .map(|choice| crate::ui::png(choice.thumb))
        .chain(std::iter::once(crate::ui::png(include_bytes!(
            "../assets/app-icons/thumbs/nimbra-dark.png"
        ))))
        .collect()
});

impl Choice {
    /// What Settings shows: the default in the appearance in use (`dark`), as the Dock does.
    pub fn thumbnail(&self, dark: bool) -> Arc<gpui::Image> {
        if self.png.is_none() && dark {
            return THUMBS[CHOICES.len()].clone();
        }
        let at = CHOICES.iter().position(|c| c.key == self.key).unwrap_or(0);
        THUMBS[at].clone()
    }
}

thread_local! {
    /// The icon in use (main thread).
    static CURRENT: Cell<&'static str> = const { Cell::new(DEFAULT) };
}

/// The key of the icon in use.
pub fn current() -> &'static str {
    CURRENT.with(Cell::get)
}

/// At launch: the kept choice goes back on the Dock. Main thread.
pub fn restore() {
    if let Some(choice) = load().and_then(|key| find(&key)) {
        CURRENT.with(|current| current.set(choice.key));
        show(choice);
        // For the Dock tile plug-in, also when the choice was kept before it came.
        tell_dock(choice.key);
    }
}

/// Picked in Settings: shown in the Dock at once, and kept. Main thread.
pub fn choose(key: &str) {
    let Some(choice) = find(key) else {
        return;
    };
    if current() == choice.key {
        return;
    }
    CURRENT.with(|current| current.set(choice.key));
    show(choice);
    tell_dock(choice.key);
    let key = choice.key;
    std::thread::spawn(move || save(key));
}

/// The Dock tile plug-in (macos/DockTile) keeps the icon on the Dock while Nimbra is
/// closed: it reads the choice from the app's preferences (`DockIcon`) and shows it again
/// when told it changed. Only for a kept choice: sample mail and screenshots change nothing.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn tell_dock(key: &str) {
    use objc::runtime::{BOOL, Object, YES};
    use objc::{class, msg_send, sel, sel_impl};
    if !crate::window_frame::kept() {
        return;
    }
    // SAFETY: main thread. The strings are made here and autoreleased; the defaults and the
    // notification centre are the shared ones, checked for nil before use.
    unsafe {
        let string = |text: &str| -> *mut Object {
            let text = std::ffi::CString::new(text).unwrap_or_default();
            msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()]
        };
        let defaults: *mut Object = msg_send![class!(NSUserDefaults), standardUserDefaults];
        if !defaults.is_null() {
            let _: () = msg_send![defaults, setObject: string(key) forKey: string("DockIcon")];
            let _: BOOL = msg_send![defaults, synchronize];
        }
        let center: *mut Object = msg_send![class!(NSDistributedNotificationCenter), defaultCenter];
        if !center.is_null() {
            let nil: *mut Object = std::ptr::null_mut();
            let _: () = msg_send![center,
                postNotificationName: string("com.riangle.nimbra.DockIconChanged")
                object: nil
                userInfo: nil
                deliverImmediately: YES];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn tell_dock(_: &str) {}

fn find(key: &str) -> Option<&'static Choice> {
    CHOICES.iter().find(|choice| choice.key == key)
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn show(choice: &Choice) {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    // SAFETY: main thread. The NSData copies the bytes; the NSImage made from it is handed
    // to NSApp, which keeps it, and released here. Nil puts the bundle's own icon back.
    unsafe {
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let image: *mut Object = match choice.png {
            Some(png) => {
                let data: *mut Object =
                    msg_send![class!(NSData), dataWithBytes: png.as_ptr() length: png.len()];
                let image: *mut Object = msg_send![class!(NSImage), alloc];
                msg_send![image, initWithData: data]
            }
            None => std::ptr::null_mut(),
        };
        if choice.png.is_some() && image.is_null() {
            return;
        }
        let _: () = msg_send![app, setApplicationIconImage: image];
        if !image.is_null() {
            let _: () = msg_send![image, release];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn show(_: &Choice) {}

fn path() -> Option<PathBuf> {
    crate::system::data_file("app-icon.json")
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    icon: String,
}

fn load() -> Option<String> {
    if !crate::window_frame::kept() {
        return None;
    }
    let bytes = std::fs::read(path()?).ok()?;
    serde_json::from_slice::<Kept>(&bytes)
        .ok()
        .map(|kept| kept.icon)
}

/// Blocking: call it off the main thread.
fn save(key: &str) {
    if !crate::window_frame::kept() {
        return;
    }
    let Some(path) = path() else {
        return;
    };
    let partial = path.with_extension("json.partial");
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            serde_json::to_vec(&Kept {
                icon: key.to_string(),
            })
            .map_err(std::io::Error::other)
        })
        .and_then(|json| std::fs::write(&partial, json))
        .and_then(|()| std::fs::rename(&partial, &path));
    if written.is_err() {
        eprintln!("nimbra: could not save the app icon");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_every_alternate_has_a_picture() {
        let mut keys: Vec<&str> = CHOICES.iter().map(|c| c.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), CHOICES.len());
        assert_eq!(CHOICES[0].key, DEFAULT);
        assert!(CHOICES[0].png.is_none());
        assert!(CHOICES[1..].iter().all(|c| c.png.is_some()));
    }

    #[test]
    fn an_unknown_key_is_no_choice() {
        assert!(find("no-such-icon").is_none());
        assert_eq!(find("full-moon").map(|c| c.name), Some("Full Moon"));
    }
}
