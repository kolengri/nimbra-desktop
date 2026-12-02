//! The message editor: formatted text (bold, italic, lists, links, quotes) with real line
//! wrapping, in a system web view running our own page (`editor.html`).
//!
//! The page is the only script that runs: the Content-Security-Policy allows scripts with a
//! fresh random nonce only, so inline handlers in loaded or pasted markup never run.
//! Everything loaded or pasted is filtered down to plain formatting by the page itself.
//! Nothing remote loads, the view can never navigate, and messages back to the app are
//! checked here before they are used.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use futures::channel::mpsc::UnboundedSender;
use serde::Deserialize;

pub use nimbra_core::rich::text_to_html;

/// What the editor page tells the app.
#[derive(Debug)]
pub enum EditorEvent {
    /// The page has loaded and can take content.
    Ready,
    /// The content of composer `session`, as HTML and as plain text. `edited` is false for
    /// the copy sent right after loading.
    Content {
        session: u64,
        html: String,
        text: String,
        edited: bool,
    },
    /// The formatting at the cursor: bold, italic, underline, bullets, numbers.
    Format {
        session: u64,
        state: [bool; 5],
    },
    /// The loaded content has been drawn: the view can be shown without a blank frame.
    Painted,
    /// The editor got keyboard focus.
    Focused,
    /// Arrow up at the very start, or Shift-Tab (but in a nested list item, which it takes
    /// back out): go to the Subject field.
    Up,
    /// Escape in the editor.
    Escape,
    /// ⌘↵, ⌘S or ⌘⇧F in the editor (or the keys Settings gives them), and ⇧⌘↵ (Send
    /// later's menu) and ⇧⌘A (Attach files).
    Send,
    SendLater,
    Attach,
    Save,
    ToggleFull,
    /// ⇧⌘V or ⌥⇧⌘V: paste the clipboard's text without formatting (`insert_plain`).
    PastePlain,
    /// Files dropped on the editor, to attach.
    Dropped(Vec<PathBuf>),
    /// The handle above the signature was clicked: `at` is the handle's bottom left in the
    /// view, where the menu of signatures goes.
    SignatureMenu {
        session: u64,
        at: (f32, f32),
    },
    /// The HTML source being edited (`EditorView::source`), as typed.
    Source {
        session: u64,
        text: String,
    },
}

/// The largest message the page may send back (HTML of what the user wrote).
const MAX_MESSAGE: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum Raw {
    Ready,
    Change {
        s: u64,
        html: String,
        text: String,
    },
    Loaded {
        s: u64,
        html: String,
        text: String,
    },
    State {
        s: u64,
        b: bool,
        i: bool,
        u: bool,
        ul: bool,
        ol: bool,
    },
    Painted,
    Focus,
    Key {
        k: String,
    },
    Sig {
        s: u64,
        x: f64,
        y: f64,
    },
    Source {
        s: u64,
        text: String,
    },
}

/// Turns a message from the page into an event; anything unexpected is dropped.
fn parse(body: &str) -> Option<EditorEvent> {
    if body.len() > MAX_MESSAGE {
        return None;
    }
    Some(match serde_json::from_str::<Raw>(body).ok()? {
        Raw::Ready => EditorEvent::Ready,
        Raw::Change { s, html, text } => EditorEvent::Content {
            session: s,
            html,
            text,
            edited: true,
        },
        Raw::Loaded { s, html, text } => EditorEvent::Content {
            session: s,
            html,
            text,
            edited: false,
        },
        Raw::State { s, b, i, u, ul, ol } => EditorEvent::Format {
            session: s,
            state: [b, i, u, ul, ol],
        },
        Raw::Painted => EditorEvent::Painted,
        Raw::Focus => EditorEvent::Focused,
        Raw::Key { k } => match k.as_str() {
            "up" => EditorEvent::Up,
            "esc" => EditorEvent::Escape,
            "send" => EditorEvent::Send,
            "save" => EditorEvent::Save,
            "later" => EditorEvent::SendLater,
            "attach" => EditorEvent::Attach,
            "full" => EditorEvent::ToggleFull,
            "plain" => EditorEvent::PastePlain,
            _ => return None,
        },
        Raw::Sig { s, x, y } => {
            // A place in the view, which is never far from its origin.
            let place =
                |v: f64| (v.is_finite() && (0. ..=100_000.).contains(&v)).then_some(v as f32);
            EditorEvent::SignatureMenu {
                session: s,
                at: (place(x)?, place(y)?),
            }
        }
        Raw::Source { s, text } => EditorEvent::Source { session: s, text },
    })
}

/// The editor page with a fresh nonce and the bundled fonts.
fn page(nonce: &str) -> String {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    static REGULAR: &[u8] = include_bytes!("../assets/fonts/Geist-Regular.ttf");
    static BOLD: &[u8] = include_bytes!("../assets/fonts/Geist-SemiBold.ttf");
    include_str!("editor.html")
        .replace("__NONCE__", nonce)
        .replace("__REGULAR__", &STANDARD.encode(REGULAR))
        .replace("__BOLD__", &STANDARD.encode(BOLD))
}

// The HTML part sent and a draft's signature: the engine's (both apps send the same).
pub use nimbra_core::composing::{
    draft_parts, message_html, message_html_quoting, split_signature,
};

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod platform {
    use super::{EditorEvent, Events, page, parse};
    #[cfg(windows)]
    use crate::windows_platform::{TRACE_EDITOR, editor_location, trace_editor};
    use wry::dpi::{LogicalPosition, LogicalSize};
    use wry::{DragDropEvent, NewWindowResponse, Rect, WebView};

    pub struct EditorView {
        pub(super) view: WebView,
        pub events: Events,
    }

    impl EditorView {
        /// Creates the hidden editor and its event stream.
        pub(super) fn new(window: &crate::native_child::Parent) -> Option<Self> {
            let (events, incoming) = Events::channel();
            let mut nonce = [0u8; 18];
            getrandom::getrandom(&mut nonce).ok()?;
            let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
            let drops = events.clone();
            #[cfg(target_os = "macos")]
            let builder = wry::WebViewBuilder::new();
            #[cfg(windows)]
            let mut context = crate::windows_platform::webview_context()?;
            #[cfg(windows)]
            let builder = crate::windows_platform::webview_builder(&mut context);
            #[cfg(windows)]
            let builder = if *TRACE_EDITOR {
                trace_editor("starting Wry constructor");
                builder.with_on_page_load_handler(|phase, url| {
                    let stage = match phase {
                        wry::PageLoadEvent::Started => "content loading",
                        wry::PageLoadEvent::Finished => "navigation completed",
                    };
                    trace_editor(format_args!("{stage}, location={}", editor_location(&url)));
                })
            } else {
                builder
            };
            #[cfg(target_os = "macos")]
            let builder = builder
                .with_html(page(&nonce))
                .with_navigation_handler(|url| url == "about:blank");
            #[cfg(windows)]
            let builder = crate::windows_platform::EDITOR
                .install(builder, page(&nonce).into_bytes().into())
                .with_url(crate::windows_platform::EDITOR.url);
            let view = builder
                .with_incognito(true)
                .with_devtools(false)
                .with_visible(false)
                // No page colour of WebKit's own: where the page has not painted yet (the
                // strip a resize uncovers, for a frame) the composer's card shows through,
                // which is the page's colour, instead of a light flash.
                .with_transparent(true)
                .with_ipc_handler(move |request| {
                    #[cfg(windows)]
                    if request.uri() != crate::windows_platform::EDITOR.url {
                        return;
                    }
                    if let Some(event) = parse(request.body()) {
                        #[cfg(windows)]
                        if matches!(event, EditorEvent::Ready) {
                            trace_editor("received Ready IPC");
                        }
                        let _ = events.unbounded_send(event);
                    }
                })
                .with_drag_drop_handler(move |event| match event {
                    // Files become attachments instead of being opened by the page.
                    DragDropEvent::Drop { paths, .. } if !paths.is_empty() => {
                        let _ = drops.unbounded_send(EditorEvent::Dropped(paths));
                        true
                    }
                    DragDropEvent::Enter { paths, .. } => !paths.is_empty(),
                    _ => false,
                })
                .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                .build_as_child(window);
            #[cfg(windows)]
            let view = view.inspect_err(|error| {
                trace_editor(format_args!("Wry constructor failed: {error}"));
            });
            let view = view.ok()?;
            #[cfg(target_os = "macos")]
            {
                use wry::WebViewExtMacOS as _;
                let webview = view.webview();
                // SAFETY: main thread, the WKWebView wry has just made.
                unsafe {
                    crate::webkeys::mark_editor(&*webview as *const _ as *mut objc::runtime::Object)
                };
            }
            Some(Self {
                view,
                events: incoming,
            })
        }

        fn call(&self, function: &str, args: &[serde_json::Value]) {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            let _ = self.view.evaluate_script(&format!(
                "window.nimbra && window.nimbra.{function}({})",
                args.join(",")
            ));
        }

        /// Shows composer `session`'s content and the quoted message below it.
        pub fn load(&self, session: u64, html: &str, quoted: &str, focus: bool) {
            // The shortcuts in effect, which Settings may have changed since the last load.
            self.call("keys", &[crate::shortcuts::editor_keys()]);
            self.call(
                "load",
                &[session.into(), html.into(), quoted.into(), focus.into()],
            );
            if focus {
                let _ = self.view.focus();
            }
        }

        /// Shows `html` (from `signature::for_display`) as the signature, under a handle
        /// that opens the menu of signatures. Empty: no signature, the handle only.
        pub fn signature(&self, html: &str) {
            self.call("signature", &[html.into()]);
        }

        /// Shows `text` as editable HTML source for `session`, in place of the formatted
        /// text; each change comes back as `EditorEvent::Source`. `load` goes back.
        pub fn source(&self, session: u64, text: &str) {
            self.call("source", &[session.into(), text.into()]);
        }

        /// What the empty editor says.
        pub fn placeholder(&self, text: &str) {
            self.call("placeholder", &[text.into()]);
        }

        /// Inserts `text` at the cursor as plain text, with no formatting.
        pub fn insert_plain(&self, text: &str) {
            self.call("insertPlain", &[text.into()]);
        }

        /// One of the page's formatting commands ("bold", "link", …).
        pub fn exec(&self, command: &str) {
            let _ = self.view.focus();
            self.call("exec", &[command.into()]);
        }

        /// Colours and layout, as CSS custom properties.
        pub fn theme(&self, vars: serde_json::Value) {
            self.call("theme", &[vars]);
        }

        pub fn focus(&self) {
            let _ = self.view.focus();
            self.call("focus", &[]);
        }

        /// Gives the keyboard back to the app's own view.
        pub fn blur(&self) {
            let _ = self.view.focus_parent();
        }

        pub fn set_bounds(&self, x: f32, y: f32, width: f32, height: f32) {
            let _ = self.view.set_bounds(Rect {
                position: LogicalPosition::new(x as f64, y as f64).into(),
                size: LogicalSize::new(width.max(1.) as f64, height.max(1.) as f64).into(),
            });
        }

        pub fn set_visible(&self, visible: bool) {
            let _result = self.view.set_visible(visible);
            #[cfg(windows)]
            if visible && *TRACE_EDITOR {
                static FIRST_SHOW: std::sync::Once = std::sync::Once::new();
                FIRST_SHOW.call_once(|| trace_editor(format_args!("first show: {_result:?}")));
            }
        }

        /// See-through (`false`) or not: the view stays on screen and keeps running (a
        /// hidden one stops drawing), but shows nothing until its page has drawn.
        #[allow(unexpected_cfgs)]
        pub fn set_opaque(&self, opaque: bool) {
            #[cfg(target_os = "macos")]
            {
                use objc::{msg_send, sel, sel_impl};
                use wry::WebViewExtMacOS as _;
                let webview = self.view.webview();
                let alpha: f64 = if opaque { 1. } else { 0. };
                // SAFETY: main thread, the live WKWebView wry made (an NSView).
                unsafe {
                    let _: () = msg_send![&*webview as *const _ as *mut objc::runtime::Object,
                        setAlphaValue: alpha];
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = opaque;
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use super::Events;

    /// No web view here; the composer keeps its plain-text editor.
    pub struct EditorView {
        pub events: Events,
    }

    impl EditorView {
        pub fn new(_: &gpui::Window) -> Option<Self> {
            None
        }
        pub fn load(&self, _: u64, _: &str, _: &str, _: bool) {}
        pub fn signature(&self, _: &str) {}
        pub fn source(&self, _: u64, _: &str) {}
        pub fn placeholder(&self, _: &str) {}
        pub fn exec(&self, _: &str) {}
        pub fn insert_plain(&self, _: &str) {}
        pub fn theme(&self, _: serde_json::Value) {}
        pub fn focus(&self) {}
        pub fn blur(&self) {}
        pub fn set_bounds(&self, _: f32, _: f32, _: f32, _: f32) {}
        pub fn set_visible(&self, _: bool) {}
        pub fn set_opaque(&self, _: bool) {}
    }
}

pub use platform::EditorView;

/// The UI thread normally consumes events asynchronously. A desk move drains queued
/// body changes synchronously before the destination editor reads the composer.
#[derive(Clone)]
pub struct Events(Rc<RefCell<futures::channel::mpsc::UnboundedReceiver<EditorEvent>>>);

impl Events {
    fn channel() -> (UnboundedSender<EditorEvent>, Self) {
        let (send, receive) = futures::channel::mpsc::unbounded();
        (send, Self(Rc::new(RefCell::new(receive))))
    }

    pub async fn next(&self) -> Option<EditorEvent> {
        use futures::StreamExt as _;
        std::future::poll_fn(|cx| self.0.borrow_mut().poll_next_unpin(cx)).await
    }

    pub fn body_before_move(&self, serial: u64) -> impl Iterator<Item = EditorEvent> {
        std::iter::from_fn(|| self.0.borrow_mut().try_recv().ok()).filter(
            move |event| matches!(event, EditorEvent::Content {session, ..} if *session == serial),
        )
    }
}

pub struct Request(crate::native_child::Child<Rc<EditorView>>);

impl Request {
    pub fn poll(
        pending: &mut Option<Self>,
        window: &gpui::Window,
        cx: &gpui::App,
    ) -> std::task::Poll<Option<Rc<EditorView>>> {
        let request = pending.get_or_insert_with(|| {
            #[cfg(windows)]
            crate::windows_platform::trace_editor("queued construction");
            Self(crate::native_child::build(
                window,
                cx,
                |parent| EditorView::new(parent).map(Rc::new),
                #[cfg(windows)]
                |editor, hwnd| {
                    let attached = crate::native_child::attach(&editor.view, hwnd);
                    crate::windows_platform::trace_editor(format_args!(
                        "attach to HWND={hwnd}: {}",
                        attached.is_some()
                    ));
                    attached
                },
            ))
        });
        if request.0.pending() {
            return std::task::Poll::Pending;
        }
        let request = pending.take().unwrap();
        #[cfg(windows)]
        crate::windows_platform::trace_editor(if request.0.get().is_some() {
            "GPUI adopted the editor"
        } else {
            "construction request returned no editor"
        });
        std::task::Poll::Ready(request.0.get().cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_a_desk_applies_queued_body_edits_only_to_its_composer() {
        let (send, events) = Events::channel();
        let old_page = events.clone();
        // The normal receiver is waiting when the page posts. The desk moves before
        // the foreground executor polls it again.
        let mut waiting = std::pin::pin!(old_page.next());
        let mut cx = std::task::Context::from_waker(futures::task::noop_waker_ref());
        assert!(std::future::Future::poll(waiting.as_mut(), &mut cx).is_pending());
        for json in [
            r#"{"t":"change","s":7,"html":"first","text":"first"}"#,
            r#"{"t":"key","k":"send"}"#,
            r#"{"t":"change","s":8,"html":"other","text":"other"}"#,
            r#"{"t":"change","s":7,"html":"<b>final</b>","text":"final"}"#,
        ] {
            send.unbounded_send(parse(json).unwrap()).unwrap();
        }
        let body: Vec<_> = events
            .body_before_move(7)
            .map(|event| {
                let EditorEvent::Content {
                    html,
                    text,
                    edited: true,
                    ..
                } = event
                else {
                    panic!("unexpected editor event")
                };
                (html, text)
            })
            .collect();
        assert_eq!(
            body,
            [
                ("first".into(), "first".into()),
                ("<b>final</b>".into(), "final".into())
            ]
        );
        drop(send);
        assert!(futures::executor::block_on(waiting).is_none());
    }

    #[test]
    fn the_page_only_runs_its_own_script() {
        let page = page("abc123");
        assert!(page.contains("script-src 'nonce-abc123'"));
        assert!(page.contains("<script nonce=\"abc123\">"));
        assert!(page.contains("default-src 'none'") && page.contains("img-src data:;"));
        assert_eq!(page.matches("<script").count(), 1);
        assert!(!page.contains("__"));
    }

    #[test]
    fn page_messages_are_checked() {
        assert!(matches!(
            parse(r#"{"t":"ready"}"#),
            Some(EditorEvent::Ready)
        ));
        assert!(matches!(
            parse(r#"{"t":"change","s":3,"html":"<b>x</b>","text":"x"}"#),
            Some(EditorEvent::Content {
                session: 3,
                edited: true,
                ..
            })
        ));
        assert!(matches!(
            parse(r#"{"t":"key","k":"up"}"#),
            Some(EditorEvent::Up)
        ));
        assert!(parse(r#"{"t":"key","k":"rm -rf"}"#).is_none());
        assert!(matches!(
            parse(r#"{"t":"sig","s":2,"x":20.5,"y":180}"#),
            Some(EditorEvent::SignatureMenu {
                session: 2,
                at: (20.5, 180.)
            })
        ));
        assert!(parse(r#"{"t":"sig","s":2,"x":-5,"y":180}"#).is_none());
        assert!(parse(r#"{"t":"sig","s":2,"x":"20","y":180}"#).is_none());
        assert!(parse(r#"{"t":"sig","s":2,"x":1e300,"y":1}"#).is_none());
        assert!(parse(r#"{"t":"sig","s":2}"#).is_none());
        assert!(matches!(
            parse(r#"{"t":"source","s":4,"text":"<b>x</b>"}"#),
            Some(EditorEvent::Source { session: 4, .. })
        ));
        assert!(parse(r#"{"t":"source","s":4}"#).is_none());
        assert!(parse(r#"{"t":"navigate","to":"https://x"}"#).is_none());
        assert!(parse("not json").is_none());
    }
}
