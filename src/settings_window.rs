//! The Settings window: its own window with a sidebar of sections. It reads and changes the
//! app's state (the `Nimbra` entity) and saves the preferences as they change.

use std::time::Instant;

use super::PhotoAnswer;
use super::*;
use crate::settings::{MarkRead, TextSize, ThemeChoice};

/// The app's icon on About, in points.
const ABOUT_ICON: f32 = 96.;
/// The Default mail app row's control, in every state (the Make default button, the badge,
/// or nothing yet): the height that keeps it a 48 pt row like the others (see `row`).
const MAIL_APP_CONTROL: f32 = 28.;

/// The app's icon in its light (Default) and Dark appearances, rendered from
/// `assets/AppIcon.icon` (docs/development.md: how to render them again).
pub(super) static APP_ICON: std::sync::LazyLock<std::sync::Arc<gpui::Image>> =
    std::sync::LazyLock::new(|| crate::ui::png(include_bytes!("../assets/app-icon.png")));
pub(super) static APP_ICON_DARK: std::sync::LazyLock<std::sync::Arc<gpui::Image>> =
    std::sync::LazyLock::new(|| crate::ui::png(include_bytes!("../assets/app-icon-dark.png")));

/// The screenshot states that open Settings (`NIMBRA_SCREEN`), and the section each opens
/// on. One list, read both where the app opens the window and where it picks the section:
/// a state named in one place and not the other opened the window on General.
const SCREENS: &[(&str, Tab)] = &[
    ("settings", Tab::General),
    ("settings-account", Tab::Accounts),
    ("settings-accounts", Tab::Accounts),
    ("settings-accounts-picture", Tab::Accounts),
    ("settings-remove", Tab::Accounts),
    ("settings-appearance", Tab::Appearance),
    ("settings-reading", Tab::Reading),
    ("settings-composing", Tab::Composing),
    ("settings-composing-html", Tab::Composing),
    ("settings-composing-preview", Tab::Composing),
    ("settings-notifications", Tab::Notifications),
    ("settings-appearance", Tab::Appearance),
    ("settings-privacy", Tab::Privacy),
    ("settings-shortcuts", Tab::Shortcuts),
    ("settings-shortcuts-record", Tab::Shortcuts),
    ("settings-shortcuts-replace", Tab::Shortcuts),
    ("settings-shortcuts-search", Tab::Shortcuts),
    ("settings-shortcuts-reset", Tab::Shortcuts),
    ("settings-about", Tab::About),
];

/// The section a screenshot state opens Settings on, when it opens Settings.
pub(super) fn screen_tab(screen: &str) -> Option<Tab> {
    SCREENS
        .iter()
        .find(|(name, _)| *name == screen)
        .map(|(_, tab)| *tab)
}

/// How a signature is edited in Settings › Composing.
#[derive(Clone, Copy, PartialEq)]
enum SigMode {
    /// Formatted text, in the composer's own editor.
    Text,
    /// The HTML source.
    Html,
    /// Drawn natively, read-only, as a reader would see it (images as placeholders).
    Preview,
}

/// The chip picked among an account's signatures.
#[derive(Clone, PartialEq)]
enum SigPick {
    Signature(String),
    /// "No signature".
    Nothing,
}

/// The signature editor's height: room for a long signature without the page scrolling.
const SIG_EDITOR_HEIGHT: f32 = 190.;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tab {
    General,
    Accounts,
    Appearance,
    Reading,
    Composing,
    Notifications,
    Privacy,
    Shortcuts,
    About,
}

impl Tab {
    const ALL: [Tab; 9] = [
        Tab::General,
        Tab::Accounts,
        Tab::Appearance,
        Tab::Reading,
        Tab::Composing,
        Tab::Notifications,
        Tab::Privacy,
        Tab::Shortcuts,
        Tab::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Tab::General => "General",
            Tab::Accounts => "Accounts",
            Tab::Appearance => "Appearance",
            Tab::Reading => "Reading",
            Tab::Composing => "Composing",
            Tab::Notifications => "Notifications",
            Tab::Privacy => "Privacy & Security",
            Tab::Shortcuts => "Shortcuts",
            Tab::About => "About",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Tab::General => "zap",
            Tab::Accounts => "users",
            Tab::Appearance => "sun",
            Tab::Reading => "mail",
            Tab::Composing => "draft",
            Tab::Notifications => "bell",
            Tab::Privacy => "lock",
            Tab::Shortcuts => "list",
            Tab::About => "sparkles",
        }
    }
}

pub(super) struct SettingsWindow {
    owner: Entity<Nimbra>,
    tab: Tab,
    pending_focus: Option<FocusHandle>,
    /// Signatures (Composing): the account shown, `None` for the default account (or the
    /// first).
    sig_account: Option<String>,
    /// The chip picked; `None` until one is, which shows the account's default.
    sig_pick: Option<SigPick>,
    sig_mode: SigMode,
    /// The picked signature's name, and which signature it holds.
    sig_name: Entity<TextInput>,
    sig_name_for: Option<String>,
    /// The HTML source as typed, for the signature it belongs to: what is kept is that,
    /// cleaned, and the source view is not loaded again with the cleaned copy while typing.
    sig_source: Option<(String, String)>,
    /// The signature asking to be deleted (id, name), in a dialog.
    confirm_delete: Option<(String, String)>,
    /// The formatted text and HTML editor: the composer's (a web view), a second one, made
    /// the first time it is needed.
    sig_editor_request: Option<crate::editor::Request>,
    sig_editor: Option<std::rc::Rc<crate::editor::EditorView>>,
    sig_editor_failed: bool,
    sig_editor_ready: bool,
    /// The signature editor's page has drawn since it was made (hidden until then, so its
    /// blank first frames never flash).
    sig_painted: bool,
    sig_editor_dark: Option<bool>,
    /// What the editor shows (signature id, mode), and the session it was loaded as.
    sig_loaded: Option<(String, SigMode)>,
    sig_session: u64,
    sig_shown: bool,
    /// GPUI's keyboard focus while typing in the editor (its "Editor" key context), and
    /// whether it had it at the last frame.
    sig_editor_focus: FocusHandle,
    sig_keys: bool,
    /// The account field's place in the window (left, bottom, width), where its list opens.
    sig_anchor: std::rc::Rc<std::cell::Cell<(f32, f32, f32)>>,
    /// The signature chips' row, scrolled sideways when they do not fit, and whether it has
    /// been drawn once since Composing opened (its width is known from the second frame).
    sig_chips_scroll: gpui::ScrollHandle,
    sig_chips_measured: bool,
    /// A press on the chips that may drag them sideways, and whether the last press did
    /// (then letting go picks nothing).
    sig_drag: Option<crate::drag_scroll::DragScroll>,
    sig_dragged: bool,
    sig_picker: Option<gpui::WindowHandle<AccountPicker>>,
    /// The width a card's row has inside its padding, at the window's width now: what a
    /// segmented choice must fit in (beside its label), or it is drawn as a list field.
    room: f32,
    /// Each list field's place in the window (left, bottom, width), by the choice's id.
    choice_anchors: std::cell::RefCell<HashMap<&'static str, ChoiceAnchor>>,
    /// The "Send new messages from" field's place in the window, as `sig_anchor`.
    send_anchor: std::rc::Rc<std::cell::Cell<(f32, f32, f32)>>,
    /// A first click on a destructive button arms it; a second within 4 s does it.
    armed: Option<(&'static str, Instant)>,
    /// The account whose Remove asks for confirmation (id, address), in a dialog.
    confirm_remove: Option<(String, String)>,
    /// The dialog's keyboard focus, for Esc and Return.
    dialog_focus: FocusHandle,
    /// A segmented choice that just changed: the option it slides from, when, and a
    /// count that keys the slide.
    slides: std::collections::HashMap<&'static str, (usize, Instant, usize)>,
    /// Which app opens email links, as last read (read again whenever this window is
    /// brought forward: it is changed in other apps too).
    mail_app: Option<crate::integration::MailApp>,
    making_default: bool,
    /// Shortcuts: the action whose key is being typed (with a first step typed so far, for
    /// a two-step key like G then I), the keyboard focus that takes it, a question before a
    /// key moves from another action, and why a key was refused.
    record: Option<Record>,
    /// Shortcuts: the field that finds actions by name.
    sc_search: Entity<TextInput>,
    record_focus: FocusHandle,
    /// Whether the recorder had the keyboard at the last frame.
    record_held: bool,
    record_epoch: usize,
    ask: Option<Ask>,
    refused: Option<(&'static str, SharedString)>,
    /// Reset all shortcuts asks first, in a dialog.
    confirm_reset_shortcuts: bool,
    _activation: Option<gpui::Subscription>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl SettingsWindow {
    /// `dark` comes from the app (which is busy opening this window, so it cannot be read
    /// here). The window opens on General; `show` moves it to another section.
    pub(super) fn new(owner: Entity<Nimbra>, dark: bool, cx: &mut Context<Self>) -> Self {
        let t = Theme::of(dark);
        let subscriptions = vec![cx.observe(&owner, |_, _, cx| cx.notify())];
        let screen = std::env::var("NIMBRA_SCREEN").unwrap_or_default();
        // NIMBRA_SCREEN=settings-remove opens Accounts asking to remove the first one.
        let asking = (screen == "settings-remove")
            .then(|| owner.read(cx).settings.accounts.first().cloned())
            .flatten()
            .map(|a| (a.id, a.email));
        // The HTML and Preview screenshots show the sample's signature in HTML (its second).
        let sig_mode = match screen.as_str() {
            "settings-composing-html" => SigMode::Html,
            "settings-composing-preview" => SigMode::Preview,
            _ => SigMode::Text,
        };
        let sig_pick = (sig_mode != SigMode::Text)
            .then(|| owner.read(cx).settings.signatures.get(1).cloned())
            .flatten()
            .map(|s| SigPick::Signature(s.id));
        let sig_name = cx.new(|cx| TextInput::new(cx, "Untitled", t.faint, t.violet));
        let mut subscriptions = subscriptions;
        let record_focus = cx.focus_handle();
        let dialog_focus = cx.focus_handle();
        let sc_search = cx.new(|cx| {
            let mut input = TextInput::new(cx, "Search shortcuts", t.faint, t.violet);
            // The screenshot of a search: NIMBRA_SEARCH typed, or "reply".
            if screen == "settings-shortcuts-search" {
                let typed = std::env::var("NIMBRA_SEARCH").unwrap_or_else(|_| "reply".into());
                input.set(typed, usize::MAX, cx);
            }
            input
        });
        subscriptions.push(cx.subscribe(&sc_search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Changed) {
                cx.notify();
            }
        }));
        // Closed while a key was being typed: the app's keys come back.
        subscriptions.push(cx.on_release(|this: &mut SettingsWindow, cx| {
            if this.record.is_some() {
                crate::apply_shortcuts(cx);
            }
        }));
        subscriptions.push(cx.subscribe(&sig_name, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Changed) {
                this.name_changed(cx);
            }
        }));
        SettingsWindow {
            owner,
            // A screenshot state opens on its own section (`SCREENS`); otherwise General.
            tab: screen_tab(&screen).unwrap_or(Tab::General),
            // The screenshot of a key being typed holds the keyboard, as a click would.
            pending_focus: match screen.as_str() {
                "settings-shortcuts-record" => Some(record_focus.clone()),
                "settings-shortcuts-reset" => Some(dialog_focus.clone()),
                _ => None,
            },
            sig_account: None,
            sig_pick,
            sig_mode,
            sig_name,
            sig_name_for: None,
            sig_source: None,
            confirm_delete: None,
            sig_editor_request: None,
            sig_editor: None,
            sig_editor_failed: false,
            sig_editor_ready: false,
            sig_painted: false,
            sig_editor_dark: None,
            sig_loaded: None,
            sig_session: 0,
            sig_shown: false,
            sig_editor_focus: cx.focus_handle(),
            sig_keys: false,
            sig_anchor: Default::default(),
            sig_chips_scroll: gpui::ScrollHandle::new(),
            sig_chips_measured: false,
            sig_drag: None,
            sig_dragged: false,
            sig_picker: None,
            room: f32::MAX,
            choice_anchors: Default::default(),
            send_anchor: Default::default(),
            armed: None,
            confirm_remove: asking,
            dialog_focus,
            slides: std::collections::HashMap::new(),
            mail_app: None,
            making_default: false,
            record: (screen == "settings-shortcuts-record").then_some(Record {
                id: "next",
                first: None,
            }),
            sc_search,
            record_focus,
            record_held: false,
            record_epoch: 0,
            // The screenshot of the question: G typed for Next conversation (every Go to has it),
            // under Previous conversation left with no key (in memory only, never saved).
            ask: (screen == "settings-shortcuts-replace").then(|| {
                crate::shortcuts::set_current(crate::shortcuts::clear(
                    &crate::shortcuts::current(),
                    "prev",
                ));
                Ask {
                    id: "next",
                    keys: vec!["g".into()],
                    losers: vec![
                        "go-inbox",
                        "go-starred",
                        "go-snoozed",
                        "go-sent",
                        "go-drafts",
                        "go-all-mail",
                    ],
                    reset: false,
                }
            }),
            refused: None,
            // The screenshot of Reset all asking, with two shortcuts changed (in memory only).
            confirm_reset_shortcuts: screen == "settings-shortcuts-reset" && {
                use crate::shortcuts::{clear, current, replace, set_current};
                set_current(replace(&clear(&current(), "prev"), "mark-done", "d"));
                true
            },
            _activation: None,
            _subscriptions: subscriptions,
        }
    }

    /// Moves to a section; for Composing, to `account`'s signatures when one is given.
    pub(super) fn show(&mut self, tab: Tab, account: Option<String>, cx: &mut Context<Self>) {
        if tab != self.tab {
            self.end_record(cx);
            self.sig_chips_measured = false;
        }
        self.tab = tab;
        self.armed = None;
        if let Some(account) = account
            && self.sig_account.as_ref() != Some(&account)
        {
            self.sig_account = Some(account);
            self.sig_pick = None;
        }
        cx.notify();
    }

    /// Asks macOS which app opens email links, off the main thread.
    fn read_mail_app(&mut self, cx: &mut Context<Self>) {
        if !bundled() {
            return;
        }
        // Badges may have been turned on or off in System Settings meanwhile too.
        crate::notify::refresh_settings();
        cx.spawn(async move |this, cx| {
            let app = cx
                .background_spawn(async { crate::integration::default_mail_app() })
                .await;
            this.update(cx, |this, cx| {
                if this.mail_app != app {
                    this.mail_app = app;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn make_default_mail_app(&mut self, cx: &mut Context<Self>) {
        if self.making_default {
            return;
        }
        self.making_default = true;
        cx.notify();
        // This copy, by its own path: GPUI's register_url_scheme takes whichever copy macOS
        // finds for the bundle id, which may be an older one.
        let done = crate::integration::make_default_mail_app();
        cx.spawn(async move |this, cx| {
            let result = done.await.unwrap_or_else(|_| Err("failed".into()));
            this.update(cx, |this, cx| {
                this.making_default = false;
                // Empty: the user chose to keep their current app when macOS asked.
                if matches!(&result, Err(message) if !message.is_empty()) {
                    this.owner.update(cx, |n, cx| {
                        n.notice = Some(
                            "macOS did not make Nimbra the default mail app. Try again in a moment."
                                .into(),
                        );
                        cx.notify();
                    });
                }
                this.read_mail_app(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Changes a preference and saves it.
    fn set(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Nimbra)) {
        self.owner.update(cx, |n, cx| {
            change(n);
            n.save_settings(cx);
            cx.notify();
        });
    }

    fn is_armed(&self, key: &str) -> bool {
        self.armed
            .is_some_and(|(k, at)| k == key && at.elapsed().as_secs() < 4)
    }

    /// Remove: asks first, in a dialog.
    fn ask_remove(&mut self, id: String, email: String, cx: &mut Context<Self>) {
        self.confirm_remove = Some((id, email));
        self.pending_focus = Some(self.dialog_focus.clone());
        cx.notify();
    }

    fn cancel_remove(&mut self, cx: &mut Context<Self>) {
        self.confirm_remove = None;
        cx.notify();
    }

    fn confirm_remove(&mut self, cx: &mut Context<Self>) {
        if let Some((id, _)) = self.confirm_remove.take() {
            self.owner.update(cx, |n, cx| n.remove_account(id, cx));
        }
        cx.notify();
    }

    /// The dialog over the window: what goes and what stays, Cancel and Remove.
    fn remove_dialog(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, email) = self.confirm_remove.as_ref()?;
        let danger = div()
            .id("confirm-remove")
            .flex()
            .flex_none()
            .items_center()
            .px(dp(14.))
            .py(dp(6.))
            .rounded(dp(9.))
            .bg(t.rose)
            .text_color(gpui::white())
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .child("Sign out")
            .on_click(cx.listener(|this, _, _, cx| this.confirm_remove(cx)));
        Some(
            div()
                .id("remove-dialog-scrim")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(t.scrim)
                .occlude()
                .track_focus(&self.dialog_focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => this.cancel_remove(cx),
                        "enter" => this.confirm_remove(cx),
                        _ => {}
                    }
                }))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.cancel_remove(cx)),
                )
                .child(
                    div()
                        .id("remove-dialog")
                        .w(dp(400.))
                        .flex()
                        .flex_col()
                        .gap(dp(10.))
                        .p(dp(24.))
                        .rounded(dp(16.))
                        .bg(t.raised)
                        .border_1()
                        .border_color(t.border_strong)
                        .shadow(vec![shadow(
                            c(0x000000, if t.dark { 0.6 } else { 0.2 }),
                            24.,
                            60.,
                            -10.,
                        )])
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_size(dp(15.))
                                .line_height(dp(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Sign out of {email}?")),
                        )
                        .child(
                            div().text_color(t.text2).child(
                                "Nimbra signs out of it and deletes its mail from this Mac. \
                                 Its mail on the server, and your other accounts, stay as they are.",
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(dp(8.))
                                .pt(dp(10.))
                                .child(
                                    button(t, ButtonKind::Secondary, "Cancel", None)
                                        .id("cancel-remove")
                                        .press_soft()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.cancel_remove(cx)),
                                        ),
                                )
                                .child(danger),
                        ),
                )
                .into_any_element(),
        )
    }

    fn arm(&mut self, key: &'static str, cx: &mut Context<Self>) -> bool {
        if self.is_armed(key) {
            self.armed = None;
            return true;
        }
        self.armed = Some((key, Instant::now()));
        cx.notify();
        false
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Every window draws at the interface zoom.
        crate::ui::apply_zoom(window);
        if self._activation.is_none() {
            self.read_mail_app(cx);
            self._activation = Some(cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.read_mail_app(cx);
                }
            }));
        }
        if let Some(focus) = self.pending_focus.take() {
            window.focus(&focus);
        }
        // The Add account form (it belongs to the app) wants the keyboard.
        let form = self.owner.update(cx, |n, _| n.account_form_in_settings());
        if let Some(Some(focus)) = &form {
            window.focus(focus);
        }
        self.sync_signature_editor(window, cx);
        if self.tab == Tab::Composing && !self.sig_chips_measured {
            self.sig_chips_measured = true;
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let dark = self.owner.read(cx).dark;
        let t = Theme::of(dark);
        let tab = self.tab;
        // The pane beside the sections (210), at most 680 wide, inside its padding (40 a
        // side), then inside a card's border (1 a side) and a row's padding (16 a side).
        let pane = from_screen(window.viewport_size().width) - 210.;
        self.room = pane.min(680.) - 2. * 40. - 2. * 1. - 2. * 16.;
        let content = match tab {
            Tab::General => self.general(&t, cx),
            Tab::Accounts => self.accounts(&t, cx),
            Tab::Appearance => self.appearance(&t, cx),
            Tab::Reading => self.reading(&t, cx),
            Tab::Composing => self.composing(&t, cx),
            Tab::Notifications => self.notifications(&t, cx),
            Tab::Privacy => self.privacy(&t, cx),
            Tab::Shortcuts => self.shortcuts(&t, window, cx),
            Tab::About => self.about(&t, cx),
        };
        let hover = t.hover;
        let dialog = self
            .remove_dialog(&t, cx)
            .or_else(|| self.delete_dialog(&t, cx))
            .or_else(|| self.reset_shortcuts_dialog(&t, cx));
        div()
            // A key typed for a shortcut (Shortcuts): the app's keys are let go meanwhile,
            // so every key arrives here, Escape included.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.record.is_some() {
                    cx.stop_propagation();
                    this.record_key(&event.keystroke, cx);
                }
            }))
            .child(div().absolute().track_focus(&self.record_focus))
            // Escape leaves the Add account form, as Cancel does.
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| {
                this.owner.update(cx, |n, cx| {
                    if n.account_sheet.as_ref().is_some_and(|s| s.in_settings) {
                        n.close_account_sheet(cx);
                    }
                });
                cx.notify();
            }))
            .relative()
            .flex()
            .size_full()
            .bg(t.surface)
            .font_family(crate::theme::SANS)
            .text_size(dp(13.))
            .line_height(dp(18.))
            .text_color(t.text)
            // The sections.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(dp(210.))
                    .h_full()
                    .px(dp(12.))
                    .pt(dp(52.))
                    .gap(dp(2.))
                    .bg(t.sidebar)
                    .border_r_1()
                    .border_color(t.border)
                    .children(Tab::ALL.iter().enumerate().map(|(i, item)| {
                        let item = *item;
                        let on = item == tab;
                        div()
                            .id(("settings-tab", i))
                            .flex()
                            .items_center()
                            .gap(dp(10.))
                            .px(dp(10.))
                            .h(dp(32.))
                            .rounded(dp(8.))
                            .cursor_pointer()
                            .when(on, |d| d.bg(t.selected).font_weight(FontWeight::MEDIUM))
                            .when(!on, |d| d.hover(move |s| s.bg(hover)))
                            .press(&t)
                            .child(icon(item.icon(), 16., if on { t.violet } else { t.text2 }))
                            .child(
                                div()
                                    .text_color(if on { t.text } else { t.text2 })
                                    .child(item.label()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab = item;
                                this.armed = None;
                                cx.notify();
                            }))
                    })),
            )
            // The section itself.
            .child(
                div()
                    .id("settings-content")
                    .flex_1()
                    .min_w(dp(0.))
                    .h_full()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(dp(18.))
                            // A definite width, so wrapped text is measured at its real width.
                            .w_full()
                            .px(dp(40.))
                            .map(|d| match tab {
                                // In the middle of the pane, whatever the window's size
                                // (and scrolling when it is too short).
                                // (A percentage height does not resolve inside a scroll.)
                                Tab::About => d
                                    .min_h(window.viewport_size().height)
                                    .justify_center()
                                    .py(dp(40.)),
                                _ => d.max_w(dp(680.)).pt(dp(44.)).pb(dp(40.)),
                            })
                            .when(tab != Tab::About, |d| {
                                d.child(serif(tab.label(), 34., t.text))
                            })
                            .children(content),
                    ),
            )
            .children(dialog)
    }
}

// ---------------------------------------------------------------- building blocks

/// A group of rows on a card.
fn group(t: &Theme, title: Option<&str>, rows: Vec<AnyElement>) -> AnyElement {
    let count = rows.len();
    div()
        .flex()
        .flex_col()
        .gap(dp(8.))
        .children(title.map(|title| {
            div()
                .pl(dp(4.))
                .child(overline(title.to_uppercase(), t.text3))
        }))
        .child(
            div()
                .flex()
                .flex_col()
                .rounded(dp(14.))
                .bg(t.raised)
                .border_1()
                .border_color(t.border)
                .children(rows.into_iter().enumerate().map(move |(i, row)| {
                    div()
                        .when(i + 1 < count, |d| d.border_b_1().border_color(t.border))
                        .child(row)
                })),
        )
        .into_any_element()
}

/// A row: label and explanation on the left, the control on the right.
fn row(t: &Theme, label: &str, detail: &str, control: impl IntoElement) -> AnyElement {
    row_with(
        t,
        div()
            .font_weight(FontWeight::MEDIUM)
            .child(label.to_string())
            .into_any_element(),
        detail,
        control,
    )
}

/// A row whose control is too wide to sit beside its label: the label and explanation on a
/// line each, the control under them at its own width, all at the row's left padding.
fn stacked_row(t: &Theme, label: &str, detail: &str, control: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(dp(10.))
        .min_h(dp(48.))
        .px(dp(16.))
        .py(dp(12.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(dp(2.))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(label.to_string()),
                )
                .when(!detail.is_empty(), |d| {
                    d.child(meta(detail.to_string(), t.text3))
                }),
        )
        .child(control)
        .into_any_element()
}

/// A row whose label is more than its words (a button beside them, say).
fn row_with(t: &Theme, label: AnyElement, detail: &str, control: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(dp(16.))
        // One height for every row of a card, whatever its control.
        .min_h(dp(48.))
        .px(dp(16.))
        .py(dp(10.))
        .child(
            div()
                .flex_1()
                .min_w(dp(0.))
                .flex()
                .flex_col()
                .gap(dp(2.))
                .child(label)
                .when(!detail.is_empty(), |d| {
                    d.child(meta(detail.to_string(), t.text3))
                }),
        )
        .child(control)
        .into_any_element()
}

/// An on/off switch.
fn switch(t: &Theme, on: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .w(dp(36.))
        .h(dp(21.))
        // A border either way, so the knob keeps the same inset on and off.
        .p(dp(1.))
        .border_1()
        .rounded_full()
        .cursor_pointer()
        .when(on, |d| {
            d.justify_end()
                .bg(t.violet)
                .border_color(gpui::transparent_black())
        })
        .when(!on, |d| d.bg(t.hover).border_color(t.border_strong))
        .child(
            div()
                .size(dp(17.))
                .rounded_full()
                .bg(gpui::white())
                .shadow(vec![shadow(c(0x000000, 0.25), 1., 2., 0.)]),
        )
}

impl SettingsWindow {
    /// A switch row that flips a preference.
    #[allow(clippy::too_many_arguments)]
    fn toggle(
        &self,
        t: &Theme,
        id: &'static str,
        label: &str,
        detail: &str,
        on: bool,
        cx: &mut Context<Self>,
        flip: impl Fn(&mut Nimbra) + 'static,
    ) -> AnyElement {
        row(
            t,
            label,
            detail,
            switch(t, on)
                .id(id)
                .on_click(cx.listener(move |this, _, _, cx| this.set(cx, |n| flip(n)))),
        )
    }

    /// A segmented choice of a preference; `pick` receives the index chosen and the
    /// preference is saved.
    #[allow(clippy::too_many_arguments)]
    fn choice(
        &self,
        t: &Theme,
        id: &'static str,
        beside: &str,
        options: &[&str],
        selected: usize,
        cx: &mut Context<Self>,
        pick: impl Fn(&mut Nimbra, usize) + Clone + 'static,
    ) -> AnyElement {
        self.choice_with(t, id, beside, options, selected, cx, move |this, i, cx| {
            let pick = pick.clone();
            this.set(cx, move |n| pick(n, i))
        })
    }

    /// A segmented choice; `pick` receives the index chosen. Like the inbox's All/Unread
    /// switch, the highlight slides from the old option to the new one. `beside` is the
    /// label it sits next to in its row ("" when it has the row's width): when it does not
    /// fit there at the window's width, it is a field showing the option picked, with a
    /// list of them all.
    #[allow(clippy::too_many_arguments)]
    fn choice_with(
        &self,
        t: &Theme,
        id: &'static str,
        beside: &str,
        options: &[&str],
        selected: usize,
        cx: &mut Context<Self>,
        pick: impl Fn(&mut Self, usize, &mut Context<Self>) + Clone + 'static,
    ) -> AnyElement {
        const SIZE: f32 = 12.5;
        const H: f32 = 22.;
        const GAP: f32 = 2.;
        const SLIDE: Duration = Duration::from_millis(260);
        // Each option is as wide as its label (measured) plus padding, so the highlight
        // can move between known places.
        let widths: Vec<f32> = options
            .iter()
            .map(|label| (label_width(cx, label, SIZE) + 22.).ceil())
            .collect();
        let spot = |i: usize| -> (f32, f32) {
            let x: f32 = widths[..i].iter().map(|w| w + GAP).sum();
            (x, widths[i])
        };
        // Its own width (the options, their gaps, its padding and border), and the label's
        // with the row's gap when it sits beside one.
        let natural: f32 = widths.iter().sum::<f32>()
            + GAP * (options.len().saturating_sub(1)) as f32
            + 2. * 2.
            + 2. * 1.;
        let label = if beside.is_empty() {
            0.
        } else {
            16. + label_width(cx, beside, 13.).ceil()
        };
        if natural + label > self.room {
            return self.choice_list(t, id, options, selected, cx, pick);
        }
        let (to_x, to_w) = spot(selected.min(options.len() - 1));
        let pill = div()
            .absolute()
            .top(dp(2.))
            .h(dp(H))
            .rounded(dp(6.))
            .bg(t.raised)
            .border_1()
            .border_color(t.border_strong)
            .shadow(vec![shadow(
                c(0x000000, if t.dark { 0.25 } else { 0.08 }),
                1.,
                3.,
                0.,
            )]);
        let pill = match self.slides.get(id) {
            Some(&(from, at, n))
                if at.elapsed() < SLIDE && from != selected && !crate::system::reduces_motion() =>
            {
                let (from_x, from_w) = spot(from.min(options.len() - 1));
                pill.with_animation(
                    (id, n),
                    Animation::new(SLIDE).with_easing(ease_out_quint()),
                    move |d, delta| {
                        d.left(dp(2. + from_x + (to_x - from_x) * delta))
                            .w(dp(from_w + (to_w - from_w) * delta))
                    },
                )
                .into_any_element()
            }
            _ => pill.left(dp(2. + to_x)).w(dp(to_w)).into_any_element(),
        };
        let hover = t.hover;
        div()
            .relative()
            .flex()
            .flex_none()
            .gap(dp(GAP))
            .p(dp(2.))
            .rounded(dp(8.))
            .bg(t.hover)
            .border_1()
            .border_color(t.border)
            .child(pill)
            .children(options.iter().enumerate().map(|(i, label)| {
                let on = i == selected;
                let pick = pick.clone();
                div()
                    .id((id, i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(dp(widths[i]))
                    .h(dp(H))
                    .rounded(dp(6.))
                    .cursor_pointer()
                    .text_size(dp(SIZE))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if on { t.text } else { t.text2 })
                    .when(!on, |d| d.hover(move |s| s.bg(hover)))
                    .child(label.to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if i != selected {
                            let n = this.slides.get(id).map_or(0, |s| s.2) + 1;
                            this.slides.insert(id, (selected, Instant::now(), n));
                        }
                        pick(this, i, cx)
                    }))
            }))
            .into_any_element()
    }

    /// A choice too wide for its row: a field with the option picked and a chevron, opening
    /// the list of options under it (the account fields' list), the picked one checked.
    fn choice_list(
        &self,
        t: &Theme,
        id: &'static str,
        options: &[&str],
        selected: usize,
        cx: &mut Context<Self>,
        pick: impl Fn(&mut Self, usize, &mut Context<Self>) + Clone + 'static,
    ) -> AnyElement {
        let anchor = self
            .choice_anchors
            .borrow_mut()
            .entry(id)
            .or_default()
            .clone();
        let labels: Vec<String> = options.iter().map(|o| o.to_string()).collect();
        let current = labels.get(selected).cloned().unwrap_or_default();
        let place = anchor.clone();
        div()
            .id(id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(dp(8.))
            .h(dp(30.))
            .pl(dp(12.))
            .pr(dp(10.))
            .rounded(dp(8.))
            .bg(t.hover)
            .border_1()
            .border_color(t.border)
            .cursor_pointer()
            .hover(|s| s.border_color(t.border_strong))
            .press(t)
            .text_size(dp(12.5))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .child(current)
            .child(icon("down", 14., t.text2))
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        place.set((
                            from_screen(bounds.origin.x),
                            from_screen(bounds.origin.y + bounds.size.height),
                            from_screen(bounds.size.width),
                        ));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                let pick = pick.clone();
                let pick: OptionPick = std::rc::Rc::new(move |this, i, cx| pick(this, i, cx));
                let options = labels
                    .iter()
                    .enumerate()
                    .map(|(i, label)| (label.clone(), i == selected))
                    .collect();
                this.open_list(
                    ListPick::Option(pick),
                    Vec::new(),
                    options,
                    anchor.get(),
                    window,
                    cx,
                );
            }))
            .into_any_element()
    }

    // ------------------------------------------------------------ sections

    fn general(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let n = self.owner.read(cx);
        let (login, every, updating) =
            (n.login_item, n.settings.check_every, n.settings.auto_update);
        let login_row = row(
            t,
            "Open Nimbra at login",
            "",
            switch(t, login)
                .id("login")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.owner.update(cx, |n, cx| {
                        match crate::system::set_open_at_login(!n.login_item) {
                            Ok(()) => n.login_item = !n.login_item,
                            Err(message) => n.notice = Some(message.into()),
                        }
                        cx.notify();
                    });
                })),
        );
        let every_row = row(
            t,
            "Check for new mail",
            "",
            self.choice(
                t,
                "every",
                "Check for new mail",
                &["10 s", "30 s", "1 min", "5 min"],
                match every {
                    0..=20 => 0,
                    21..=45 => 1,
                    46..=150 => 2,
                    _ => 3,
                },
                cx,
                |n, i| n.settings.check_every = [10, 30, 60, 300][i],
            ),
        );
        let update_row = self.toggle(
            t,
            "auto-update",
            "Update automatically",
            "Downloads a verified update from the fork’s GitHub releases and offers to restart.",
            updating,
            cx,
            |n| n.settings.auto_update = !n.settings.auto_update,
        );
        let mut rows = vec![login_row, every_row];
        #[cfg(any(target_os = "macos", windows))]
        rows.push(row(
            t,
            "Account and calendars",
            "Connect devices and manage your calendars.",
            button(t, ButtonKind::Secondary, "Open", None)
                .id("open-device-workspace")
                .on_click(cx.listener(|this, _, _, cx| {
                    let owner = this.owner.clone();
                    cx.defer(move |cx| super::device_window::open(owner, cx));
                })),
        ));
        if !cfg!(windows) {
            rows.push(update_row);
        }
        if bundled() {
            rows.insert(0, self.mail_app_row(t, cx));
        }
        vec![group(t, None, rows)]
    }

    fn mail_app_row(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let control = match &self.mail_app {
            None => div(),
            // Done: a soft mint badge, a check in a filled circle and the name.
            Some(app) if app.ours => div()
                .flex()
                .items_center()
                .gap(dp(7.))
                .h(dp(28.))
                .pl(dp(5.))
                .pr(dp(12.))
                .rounded_full()
                .bg(t.mint.opacity(0.1))
                .border_1()
                .border_color(t.mint.opacity(0.28))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(dp(18.))
                        .rounded_full()
                        .bg(t.mint)
                        .child(icon("done", 11., t.surface)),
                )
                .child(
                    div()
                        .text_size(dp(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text)
                        .child("Nimbra"),
                ),
            Some(app) => div()
                .flex()
                .items_center()
                .gap(dp(12.))
                .when(!app.name.is_empty(), |d| {
                    d.child(meta(app.name.clone(), t.text3))
                })
                .child(
                    button(t, ButtonKind::Secondary, "Make default", None)
                        .id("default-mail-app")
                        .h(dp(MAIL_APP_CONTROL))
                        .press_soft()
                        .when(self.making_default, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| this.make_default_mail_app(cx))),
                ),
        };
        // As tall as the button in every state, so the row keeps its height when it goes.
        let control = div()
            .flex()
            .items_center()
            .h(dp(MAIL_APP_CONTROL))
            .child(control);
        row(t, "Default mail app", "", control)
    }

    fn accounts(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        // Adding an account: the form, here in Settings, instead of the list.
        if self
            .owner
            .read(cx)
            .account_sheet
            .as_ref()
            .is_some_and(|s| s.in_settings)
        {
            return self
                .owner
                .update(cx, |n, cx| n.account_settings_page(t, cx));
        }
        let n = self.owner.read(cx);
        let accounts = n.settings.accounts.clone();
        let active = n.account_id.clone();
        let connected = n.connection.is_some();
        // Google's sign-in needs its setup; any other address does not.
        let can_add = true;
        let photos = n.photos.clone();
        let chosen = n.chosen_photos.clone();
        let picture_error = n.picture_error.clone();
        let account_hint = n.account_hint.clone();
        let photo_answers = n.photo_answers.clone();
        let active_provider = accounts
            .iter()
            .find(|a| a.id == active)
            .map(|a| provider_of(a).0);
        // A chosen picture answers for the account: nothing to say about the provider's.
        let photo_answer = n
            .photo_answers
            .get(&active)
            .copied()
            .filter(|_| connected && !chosen.contains(&active));
        let several = accounts.len() >= 2;
        // A row about the photo goes under the accounts (see the end).
        let google = matches!(active_provider, Some(Provider::Gmail));
        let microsoft = matches!(active_provider, Some(Provider::Microsoft));
        let photo_row = match photo_answer {
            Some(PhotoAnswer::NotAllowed) => google || microsoft,
            Some(PhotoAnswer::Unchecked | PhotoAnswer::None) => google,
            _ => false,
        };
        let mut rows: Vec<AnyElement> = accounts
            .iter()
            .enumerate()
            .map(|(i, account)| {
                // The account whose mail the window has: its avatar is drawn as the user's own.
                let current = account.id == active;
                let remove = (account.id.clone(), account.email.clone());
                let choose_for = account.id.clone();
                let unchoose_for = account.id.clone();
                let has_chosen = chosen.contains(&account.id);
                // A Microsoft sign-in made before Nimbra asked for the profile: signing in
                // again lets Microsoft share the photo.
                let photo_refused = provider_of(account).0 == Provider::Microsoft
                    && !has_chosen
                    && photo_answers.get(&account.id) == Some(&PhotoAnswer::NotAllowed);
                let sign_in_for = account.id.clone();
                let hint = account_hint
                    .as_ref()
                    .filter(|(id, _)| *id == account.id)
                    .map(|(_, hint)| hint.clone());
                let error = picture_error
                    .as_ref()
                    .filter(|(id, _)| *id == account.id)
                    .map(|(_, error)| error.clone());
                let initials = account
                    .email
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_default();
                let dragged = DraggedAccount {
                    id: account.id.clone(),
                    email: account.email.clone(),
                    initials: initials.clone(),
                    dark: t.dark,
                };
                let (kind, provider) = provider_of(account);
                // The photo, with where its mail comes from in a badge on its corner. Hovered,
                // it says it can be changed: a click chooses a picture of the user's own
                // (kept on this Mac, sent nowhere), and on one chosen an × takes the provider
                // badge's place to remove it.
                let hover_group = SharedString::from(format!("account-photo-{i}"));
                let scrim = t.scrim;
                let photo = div()
                    .id(("account-photo", i))
                    .group(hover_group.clone())
                    .relative()
                    .flex_none()
                    .size(dp(36.))
                    .cursor_pointer()
                    .tooltip(tip(t.dark, "Choose a picture", ""))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = choose_for.clone();
                        this.owner
                            .update(cx, |n, cx| n.choose_account_picture(id, cx));
                    }))
                    .child(if let Some(photo) = photos.get(&account.id) {
                        me_avatar(Some(photo), &initials, 36.)
                    } else if current {
                        me_avatar(None, &initials, 36.)
                    } else {
                        avatar(crate::data::tone_for(&account.email), &initials, 36.)
                            .into_any_element()
                    })
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(scrim)
                            .invisible()
                            .group_hover(hover_group.clone(), |s| s.visible())
                            .child(icon("image", 14., t.text)),
                    )
                    .child(
                        div()
                            .id(("account-provider", i))
                            .absolute()
                            .right(dp(-4.))
                            .bottom(dp(-4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(dp(18.))
                            .rounded_full()
                            .bg(t.raised)
                            .border_1()
                            .border_color(t.border_strong)
                            .when(has_chosen, |d| {
                                d.group_hover(hover_group.clone(), |s| s.invisible())
                            })
                            .tooltip(tip(t.dark, provider.clone(), ""))
                            .child(provider_logo(t, kind, 10.)),
                    )
                    .when(has_chosen, |d| {
                        d.child(
                            div()
                                .id(("remove-picture", i))
                                .absolute()
                                .right(dp(-4.))
                                .bottom(dp(-4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(dp(18.))
                                .rounded_full()
                                .bg(t.raised)
                                .border_1()
                                .border_color(t.border_strong)
                                .cursor_pointer()
                                .invisible()
                                .group_hover(hover_group, |s| s.visible())
                                .tooltip(tip(t.dark, "Remove picture", ""))
                                .child(icon("x", 10., t.text2))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    // The photo under it would choose a picture.
                                    cx.stop_propagation();
                                    let id = unchoose_for.clone();
                                    this.owner
                                        .update(cx, |n, cx| n.remove_account_picture(id, cx));
                                })),
                        )
                    });
                // Small text buttons, quieter than the card's other buttons.
                let quiet = |label: &'static str| {
                    let hover = t.hover;
                    let text = t.text;
                    div()
                        .flex()
                        .items_center()
                        .h(dp(24.))
                        .px(dp(8.))
                        .rounded(dp(6.))
                        .cursor_pointer()
                        .text_size(dp(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text2)
                        .hover(move |s| s.bg(hover).text_color(text))
                        .child(label)
                };
                let details = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(dp(2.))
                    // The provider in words, then what can be done with it.
                    .child(div().mr(dp(6.)).child(meta(provider, t.text3)))
                    .when(photo_refused, |d| {
                        d.child(
                            quiet("Sign in again")
                                .id(("photo-sign-in", i))
                                .tooltip(tip(t.dark, "To show your Microsoft photo", ""))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let id = sign_in_for.clone();
                                    this.owner
                                        .update(cx, |n, cx| n.sign_in_again_for_photo(id, cx));
                                })),
                        )
                    });
                let text = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(dp(0.))
                    .gap(dp(4.))
                    // The address.
                    .child(
                        div().flex().items_center().h(dp(22.)).min_w(dp(0.)).child(
                            div()
                                .min_w(dp(0.))
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(account.email.clone()),
                        ),
                    )
                    .child(details)
                    .when_some(error, |d, error| {
                        d.child(div().text_size(dp(12.5)).text_color(t.rose).child(error))
                    })
                    .when_some(hint, |d, hint| {
                        d.child(div().text_size(dp(12.5)).text_color(t.text3).child(hint))
                    });
                let rose = t.rose;
                let ends = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(dp(4.))
                    // Sign out asks first, in a dialog.
                    .child(
                        div()
                            .id(("remove-account", i))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(dp(30.))
                            .rounded(dp(8.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(rose.opacity(0.12)))
                            .tooltip(tip(t.dark, "Sign out", ""))
                            .group(SharedString::from(format!("remove-account-{i}")))
                            .child(icon("sign-out", 15., t.text3).group_hover(
                                SharedString::from(format!("remove-account-{i}")),
                                move |s| s.text_color(rose),
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let (id, email) = remove.clone();
                                this.ask_remove(id, email, cx);
                            })),
                    )
                    // A handle that says the row can be dragged to another place.
                    .when(several, |d| {
                        d.child(
                            div()
                                .id(("account-grip", i))
                                .flex_none()
                                .p(dp(6.))
                                .rounded(dp(6.))
                                .cursor(gpui::CursorStyle::OpenHand)
                                .tooltip(tip(t.dark, "Drag to reorder", ""))
                                .child(icon("grip", 16., t.text3)),
                        )
                    });
                let hover = t.hover;
                div()
                    .id(("account-row", i))
                    .flex()
                    .items_center()
                    .gap(dp(14.))
                    .px(dp(16.))
                    .py(dp(14.))
                    // Highlighted while another is dragged over it: square where it meets the
                    // rows around it, and rounded like the card (14, inside its border) where
                    // it is the card's own top or bottom.
                    .when(i == 0, |d| d.rounded_t(dp(13.)))
                    .when(i + 1 == accounts.len() && !photo_row, |d| {
                        d.rounded_b(dp(13.))
                    })
                    .child(photo)
                    .child(text)
                    .child(ends)
                    // Dragged onto another row, it takes that row's place.
                    .when(several, |d| {
                        d.on_drag(dragged, |dragged, _, window, cx| {
                            // A closed hand everywhere in the window until it is dropped (the
                            // drag starts once this returns).
                            window.defer(cx, |window, cx| {
                                cx.set_active_drag_cursor_style(
                                    gpui::CursorStyle::ClosedHand,
                                    window,
                                );
                            });
                            cx.new(|_| dragged.clone())
                        })
                        .drag_over::<DraggedAccount>(move |style, _, _, _| style.bg(hover))
                        .on_drop(cx.listener(
                            move |this, dragged: &DraggedAccount, _, cx| {
                                let id = dragged.id.clone();
                                this.owner.update(cx, |n, cx| n.move_account(&id, i, cx));
                            },
                        ))
                    })
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(row(t, "No account yet", "", div()));
        }
        let actions = div().flex().gap(dp(8.)).when(can_add, |d| {
            d.child(
                button(t, ButtonKind::Secondary, "Add account", None)
                    .id("add-account")
                    .press_soft()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tab = Tab::Accounts;
                        this.owner
                            .update(cx, |n, cx| n.open_account_form_in_settings(cx));
                    })),
            )
        });
        let check_again = |cx: &mut Context<Self>| {
            button(t, ButtonKind::Secondary, "Check again", None)
                .id("check-photo")
                .press_soft()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.owner.update(cx, |n, cx| n.check_photo_again(cx));
                }))
        };
        match photo_answer {
            Some(PhotoAnswer::NotAllowed) if microsoft => rows.push(row(
                t,
                "Show your Microsoft photo",
                "Click Sign in again above so Microsoft shares it. Until then, you can choose a picture of your own.",
                div(),
            )),
            _ if !google => {}
            Some(PhotoAnswer::NotAllowed) => rows.push(row(
                t,
                "Show your Google photo",
                "Allow your basic profile once in your browser, with this same account.",
                button(t, ButtonKind::Secondary, "Allow", None)
                    .id("allow-photo")
                    .press_soft()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.owner.update(cx, |n, cx| n.allow_profile_photo(cx));
                    })),
            )),
            Some(PhotoAnswer::Unchecked) => rows.push(row(
                t,
                "A letter instead of your photo?",
                "Google gives every app this picture. Your own needs the People API on in Nimbra's Google Cloud project.",
                check_again(cx),
            )),
            Some(PhotoAnswer::None) => rows.push(row(
                t,
                "Google has no photo for this account",
                "If you set one, your Workspace admin may be keeping it from apps.",
                check_again(cx),
            )),
            Some(PhotoAnswer::Theirs) | None => {}
        }
        vec![
            group(t, None, rows),
            div()
                .flex()
                .flex_col()
                .gap(dp(8.))
                .child(actions)
                // The consequence, at the moment it matters.
                .into_any_element(),
        ]
    }

    fn appearance(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let n = self.owner.read(cx);
        let (theme, size, zoom, newest_first, subject_own_line) = (
            n.settings.theme,
            n.settings.reader_text,
            (n.settings.zoom() * 100.).round() as u16,
            n.settings.newest_first,
            n.settings.subject_own_line,
        );
        // Small previews of each look.
        let tile =
            |id: usize, label: &'static str, choice: ThemeChoice, light: bool, dark: bool| {
                let on = theme == choice;
                // GPUI clips to a rectangle, not to the rounded tile: the preview's own outer
                // corners are rounded to fit inside the border (10 less its 2).
                const INNER: f32 = 8.;
                let half = |th: Theme, left: bool, right: bool| {
                    div()
                        .flex_1()
                        // Its share of the tile, whatever it holds: wider, its rounded
                        // corner would fall outside the tile and the square middle show.
                        .min_w(dp(0.))
                        .overflow_hidden()
                        .h_full()
                        .flex()
                        .bg(th.surface)
                        .when(left, |d| d.rounded_l(dp(INNER)))
                        .when(right, |d| d.rounded_r(dp(INNER)))
                        .child(
                            div()
                                .flex_none()
                                .w(dp(22.))
                                .h_full()
                                .bg(th.sidebar)
                                .when(left, |d| d.rounded_l(dp(INNER)))
                                .border_r_1()
                                .border_color(th.border),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(dp(0.))
                                .flex()
                                .flex_col()
                                .gap(dp(5.))
                                .p(dp(8.))
                                .child(div().h(dp(5.)).w(dp(40.)).rounded_full().bg(th.text2))
                                .child(
                                    div()
                                        .h(dp(4.))
                                        .w(dp(56.))
                                        .rounded_full()
                                        .bg(th.border_strong),
                                )
                                .child(
                                    div()
                                        .h(dp(4.))
                                        .w(dp(48.))
                                        .rounded_full()
                                        .bg(th.border_strong),
                                ),
                        )
                };
                // An equal share of the row each, the preview keeping its shape as the
                // window grows or shrinks.
                let mut preview = div();
                preview.style().aspect_ratio = Some(150. / 92.);
                div()
                    .id(("theme-tile", id))
                    .flex_1()
                    .min_w(dp(0.))
                    .flex()
                    .flex_col()
                    .gap(dp(8.))
                    .cursor_pointer()
                    .child(
                        preview
                            .flex()
                            .w_full()
                            .rounded(dp(10.))
                            .overflow_hidden()
                            .border_2()
                            .border_color(if on { t.violet } else { t.border })
                            .when(light, |d| d.child(half(Theme::light(), true, !dark)))
                            .when(dark, |d| d.child(half(Theme::dark(), !light, true))),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_center()
                            .text_color(if on { t.text } else { t.text2 })
                            .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.owner.update(cx, |n, cx| n.set_theme(choice, cx));
                    }))
            };
        let tiles = div()
            .flex()
            .gap(dp(16.))
            .p(dp(16.))
            .child(tile(0, "System", ThemeChoice::System, true, true))
            .child(tile(1, "Light", ThemeChoice::Light, true, false))
            .child(tile(2, "Dark", ThemeChoice::Dark, false, true))
            .into_any_element();
        let size_row = row(
            t,
            "Mail text size",
            "Emails and the message list",
            self.choice(
                t,
                "text-size",
                "Mail text size",
                &["Small", "Default", "Large", "Extra large"],
                match size {
                    TextSize::Small => 0,
                    TextSize::Default => 1,
                    TextSize::Large => 2,
                    TextSize::ExtraLarge => 3,
                },
                cx,
                |n, i| {
                    n.settings.reader_text = [
                        TextSize::Small,
                        TextSize::Default,
                        TextSize::Large,
                        TextSize::ExtraLarge,
                    ][i]
                },
            ),
        );
        let steps = crate::settings::ZOOM_STEPS;
        let zoom_row = row(
            t,
            "Interface size",
            "Everything in Nimbra's windows (⌘+ and ⌘-)",
            self.choice_with(
                t,
                "interface-size",
                "Interface size",
                &steps
                    .map(|s| format!("{s}%"))
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                steps.iter().position(|s| *s == zoom).unwrap_or(1),
                cx,
                move |this, i, cx| {
                    this.owner
                        .update(cx, |n, cx| n.set_interface_zoom(steps[i], cx));
                },
            ),
        );
        let order_row = self.toggle(
            t,
            "newest-first",
            "Newest message first",
            "Conversations open with the latest message at the top.",
            newest_first,
            cx,
            |n| n.settings.newest_first = !n.settings.newest_first,
        );
        let lines_row = self.toggle(
            t,
            "subject-own-line",
            "Subject on its own line",
            "In the message list, the start of the email goes under the subject.",
            subject_own_line,
            cx,
            |n| n.settings.subject_own_line = !n.settings.subject_own_line,
        );
        let pictures = self.profile_pictures(t, cx);
        let icons = self.app_icons(t, cx);
        vec![
            group(t, Some("Theme"), vec![tiles]),
            group(t, None, vec![zoom_row, size_row]),
            group(t, Some("App Icon"), vec![icons]),
            group(t, None, vec![order_row, lines_row]),
            group(t, Some("Profile Pictures"), pictures),
        ]
    }

    /// Settings › Appearance › App Icon: the icons to pick from, six to a row, the one in
    /// the Dock ringed. A pick shows in the Dock at once (`app_icon::choose`).
    fn app_icons(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let current = crate::app_icon::current();
        // A tile's width: a card row's room (`self.room`, the grid has a row's padding),
        // shared by six with the gaps between them. The name gets it as a definite width,
        // which GPUI's truncating needs (it keeps the size a line first measured at).
        const PER_ROW: usize = 6;
        const GAP: f32 = 12.;
        let name_width = ((self.room - GAP * (PER_ROW - 1) as f32) / PER_ROW as f32).max(24.);
        let tile = |at: usize, choice: &'static crate::app_icon::Choice| {
            let on = choice.key == current;
            let picture = gpui::img(choice.thumbnail(t.dark)).size(dp(crate::app_icon::THUMB));
            let hover = t.hover;
            div()
                .id(("app-icon", at))
                .flex_1()
                .min_w(dp(0.))
                .flex()
                .flex_col()
                .items_center()
                .gap(dp(6.))
                .cursor_pointer()
                .child(
                    div()
                        .flex_none()
                        .p(dp(2.))
                        .rounded(dp(16.))
                        .border_2()
                        .border_color(if on {
                            t.violet
                        } else {
                            gpui::transparent_black()
                        })
                        .when(!on, |d| d.hover(move |s| s.bg(hover)))
                        .child(picture),
                )
                // One line, whatever the width: a name that does not fit ends in "…".
                .child(
                    div()
                        .w(dp(name_width))
                        .truncate()
                        .text_center()
                        .text_size(dp(12.))
                        .text_color(if on { t.text } else { t.text2 })
                        .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                        .child(choice.name),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    crate::app_icon::choose(choice.key);
                    cx.notify();
                }))
        };
        let choices = &crate::app_icon::CHOICES;
        div()
            .flex()
            .flex_col()
            .gap(dp(14.))
            .p(dp(16.))
            .children(choices.chunks(PER_ROW).enumerate().map(|(r, chunk)| {
                div().flex().gap(dp(GAP)).children(
                    chunk
                        .iter()
                        .enumerate()
                        .map(|(i, choice)| tile(r * PER_ROW + i, choice)),
                )
            }))
            .child(meta(
                "Shown in the Dock, also while Nimbra is closed.".to_string(),
                t.text3,
            ))
            .into_any_element()
    }

    /// Settings › Privacy & Security › Contacts: Apple Contacts, off until turned on (turning
    /// it on asks macOS for access the first time). The row says what it does or how many
    /// contacts are kept; what went wrong shows in full sentences in a callout under the card,
    /// with the way to put it right. Restricted (or not available, as in a build without
    /// the entitlement), the switch can do nothing, so the row is greyed out and takes no
    /// clicks. Refused, the row stays as it is: the switch can still go off, but not on
    /// (the callout's Open System Settings is the way to allow it).
    fn apple_contacts(&self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use super::apple_contacts::{ABOUT, Fix};
        let state = self.owner.read(cx).apple.row();
        let disabled = !state.available;
        // Refused and off, a click could only ask again for what macOS was told no.
        let inert = disabled || (state.refused && !state.on);
        let problem = state.problem || !state.available;
        let detail = if problem {
            ABOUT
        } else {
            state.detail.as_str()
        };
        let control = switch(t, state.on)
            .id("apple-contacts-switch")
            .when(inert, |d| d.cursor_default())
            .when(!inert, |d| {
                let on = !state.on;
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.owner
                        .update(cx, |n, cx| n.set_apple_contacts_on(on, cx));
                }))
            });
        let label = div()
            .font_weight(FontWeight::MEDIUM)
            .child("Apple Contacts")
            .into_any_element();
        let card = div()
            .when(disabled, |d| {
                d.opacity(crate::theme::DISABLED).cursor_default()
            })
            .child(row_with(t, label, detail, control))
            .into_any_element();
        let mut out = vec![group(t, Some("Contacts"), vec![card])];
        if problem {
            let fix = match state.fix {
                Fix::None => None,
                Fix::Retry => Some(("Try Again", "apple-contacts-retry")),
                Fix::Ask => Some(("Allow Access", "apple-contacts-ask")),
                Fix::OpenSettings => Some(("Open System Settings", "apple-contacts-settings")),
            };
            let message = SharedString::from(state.detail.clone());
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(dp(8.))
                    .child(crate::ui::error_callout(t, &message, None))
                    // Its action under it, at the end, as in the Add account sheet.
                    .children(fix.map(|(label, id)| {
                        let open_settings = state.fix == Fix::OpenSettings;
                        div().flex().justify_end().child(
                            button(t, ButtonKind::Secondary, label, None)
                                .id(id)
                                .press_soft()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.owner.update(cx, |n, cx| {
                                        if open_settings {
                                            n.open_contacts_privacy();
                                        } else {
                                            n.retry_apple_contacts(cx);
                                        }
                                    });
                                })),
                        )
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// Settings › Privacy & Security › Profile Pictures: how picture requests leave this Mac
    /// (`private_net`).
    fn picture_privacy(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let secure_dns = self.owner.read(cx).settings.secure_dns;
        let rows = vec![self.toggle(
            t,
            "secure-dns",
            "Encrypted DNS",
            "Picture lookups go to 1.1.1.1 over HTTPS.",
            secure_dns,
            cx,
            |n| n.settings.secure_dns = !n.settings.secure_dns,
        )];
        group(t, Some("Profile Pictures"), rows)
    }

    /// Where sender pictures come from: one row per source, each with its switch, in the
    /// order they are asked (dragged to change it). Apple Contacts shows only while it can
    /// give photos (on in Privacy & Security, and allowed); hidden, it keeps its place.
    fn profile_pictures(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sources = self.owner.read(cx).settings.avatar_sources.clone();
        let apple = self.owner.read(cx).apple.wanted();
        // Indexes stay those of the whole list, which a drop moves within.
        let shown: Vec<(
            usize,
            &nimbra_core::settings::AvatarSourceSetting,
            nimbra_core::avatars::Source,
        )> = sources
            .iter()
            .enumerate()
            .filter_map(|(i, setting)| {
                let source = nimbra_core::avatars::Source::from_id(&setting.id)?;
                (apple || source != nimbra_core::avatars::Source::Apple)
                    .then_some((i, setting, source))
            })
            .collect();
        let (first, last) = (
            shown.first().map(|(i, ..)| *i),
            shown.last().map(|(i, ..)| *i),
        );
        shown
            .into_iter()
            .map(|(i, setting, source)| {
                let (label, detail) = source_words(source);
                let id = setting.id.clone();
                let flip = id.clone();
                let dragged = DraggedSource {
                    id: id.clone(),
                    label,
                    dark: t.dark,
                    grabbed_at: px(0.),
                };
                let hover = t.hover;
                let control = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(dp(10.))
                    .child(
                        switch(t, setting.enabled)
                            .id(("picture-source", i))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let flip = flip.clone();
                                this.owner.update(cx, |n, cx| {
                                    let sources =
                                        super::pictures::flipped(&n.settings.avatar_sources, &flip);
                                    n.set_avatar_sources(sources, cx);
                                });
                            })),
                    )
                    .child(
                        div()
                            .id(("picture-source-grip", i))
                            .flex_none()
                            .p(dp(6.))
                            .rounded(dp(6.))
                            .cursor(gpui::CursorStyle::OpenHand)
                            .tooltip(tip(t.dark, "Drag to reorder", ""))
                            .child(icon("grip", 16., t.text3)),
                    );
                div()
                    .id(("picture-source-row", i))
                    .w_full()
                    // Highlighted while another is dragged over it, rounded like the card
                    // (14, inside its border) where it is the card's top or bottom.
                    .when(first == Some(i), |d| d.rounded_t(dp(13.)))
                    .when(last == Some(i), |d| d.rounded_b(dp(13.)))
                    .child(row(t, label, detail, control))
                    .on_drag(dragged, |dragged, grabbed, window, cx| {
                        window.defer(cx, |window, cx| {
                            cx.set_active_drag_cursor_style(gpui::CursorStyle::ClosedHand, window);
                        });
                        cx.new(|_| DraggedSource {
                            grabbed_at: grabbed.x,
                            ..dragged.clone()
                        })
                    })
                    .drag_over::<DraggedSource>(move |style, _, _, _| style.bg(hover))
                    .on_drop(cx.listener(move |this, dragged: &DraggedSource, _, cx| {
                        let id = dragged.id.clone();
                        this.owner.update(cx, |n, cx| {
                            let sources =
                                super::pictures::moved(&n.settings.avatar_sources, &id, i);
                            if sources != n.settings.avatar_sources {
                                n.set_avatar_sources(sources, cx);
                            }
                        });
                    }))
                    .into_any_element()
            })
            .collect()
    }

    fn reading(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let n = self.owner.read(cx);
        let (mark, original, images, dark_emails) = (
            n.settings.mark_read,
            n.settings.original_view,
            n.settings.load_images,
            n.settings.dark_emails,
        );
        let mark_row = row(
            t,
            "Mark as read",
            "",
            self.choice(
                t,
                "mark",
                "Mark as read",
                &["When opened", "After 2 seconds", "Manually"],
                match mark {
                    MarkRead::Open => 0,
                    MarkRead::Delay => 1,
                    MarkRead::Never => 2,
                },
                cx,
                |n, i| n.settings.mark_read = [MarkRead::Open, MarkRead::Delay, MarkRead::Never][i],
            ),
        );
        let mut rows = vec![
            mark_row,
            self.toggle(
                t,
                "original",
                "Show original formatting",
                "Press V to switch one message.",
                original,
                cx,
                |n| {
                    n.settings.original_view = !n.settings.original_view;
                    n.original = n.settings.original_view;
                },
            ),
            self.toggle(
                t,
                "images",
                "Load remote images",
                "Images can tell senders you opened their mail.",
                images,
                cx,
                |n| {
                    n.settings.load_images = !n.settings.load_images;
                    n.original_images = n.settings.load_images;
                },
            ),
        ];
        // Darkening needs WebKit (see webview.rs), so the switch is only where it works.
        if cfg!(target_os = "macos") {
            rows.insert(
                2,
                self.toggle(
                    t,
                    "dark-emails",
                    "Darken emails in dark theme",
                    "Pictures keep their colours.",
                    dark_emails,
                    cx,
                    |n| n.settings.dark_emails = !n.settings.dark_emails,
                ),
            );
        }
        vec![group(t, None, rows)]
    }

    fn composing(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let n = self.owner.read(cx);
        let (undo, quote) = (n.settings.undo_send, n.settings.quote_replies);
        let undo_row = row(
            t,
            "Undo send",
            "",
            self.choice(
                t,
                "undo",
                "Undo send",
                &["Off", "5 s", "10 s", "20 s", "30 s"],
                match undo {
                    0 => 0,
                    1..=7 => 1,
                    8..=14 => 2,
                    15..=24 => 3,
                    _ => 4,
                },
                cx,
                |n, i| n.settings.undo_send = [0, 6, 10, 20, 30][i],
            ),
        );
        let quote_row = self.toggle(
            t,
            "quote",
            "Include the original in replies",
            "",
            quote,
            cx,
            |n| n.settings.quote_replies = !n.settings.quote_replies,
        );
        let mut rows = vec![undo_row, quote_row];
        // With several accounts: the one All inboxes and links from other apps write from.
        let n = self.owner.read(cx);
        if n.settings.accounts.len() >= 2
            && let Some(id) = n.settings.default_account().map(str::to_string)
        {
            let email = n.settings.default_email().unwrap_or_default().to_string();
            let photo = n.photos.get(&id).cloned();
            let field =
                self.account_field(t, AccountPick::SendFrom, &email, photo.as_ref(), true, cx);
            rows.insert(
                0,
                row(
                    t,
                    "Send new messages from",
                    "Used on All inboxes and for links from other apps. On a single account, its own address is used.",
                    field,
                ),
            );
        }
        let signatures = self.signatures(t, cx);
        vec![
            group(t, None, rows),
            group(t, Some("Signatures"), signatures),
        ]
    }

    // ------------------------------------------------------------ signatures

    /// The account whose signatures are shown: the one picked, or the default account.
    fn sig_account(&self, cx: &App) -> Option<(String, String)> {
        let n = self.owner.read(cx);
        let accounts = n.signature_accounts();
        let wanted = self
            .sig_account
            .clone()
            .or_else(|| n.settings.default_account().map(str::to_string));
        accounts
            .iter()
            .find(|(id, _)| Some(id) == wanted.as_ref())
            .or(accounts.first())
            .cloned()
    }

    /// The chip shown as picked: the one clicked, or the account's default.
    fn sig_pick(&self, account: &str, cx: &App) -> SigPick {
        let settings = &self.owner.read(cx).settings;
        match &self.sig_pick {
            Some(SigPick::Signature(id))
                if settings
                    .signature(id)
                    .is_some_and(|s| s.shared || s.account == account) =>
            {
                SigPick::Signature(id.clone())
            }
            Some(SigPick::Nothing) => SigPick::Nothing,
            _ => match settings.default_signature(account) {
                Some(s) => SigPick::Signature(s.id.clone()),
                None => match settings.signatures_of(account).next() {
                    // "No signature" is the default, but there are signatures to edit.
                    Some(_) if settings.default_signature.contains_key(account) => SigPick::Nothing,
                    Some(s) => SigPick::Signature(s.id.clone()),
                    None => SigPick::Nothing,
                },
            },
        }
    }

    /// The signature being edited, if a signature (not "No signature") is picked.
    fn sig_editing(&self, cx: &App) -> Option<crate::settings::Signature> {
        let (account, _) = self.sig_account(cx)?;
        match self.sig_pick(&account, cx) {
            SigPick::Signature(id) => self.owner.read(cx).settings.signature(&id).cloned(),
            SigPick::Nothing => None,
        }
    }

    fn pick_signature(&mut self, pick: SigPick, cx: &mut Context<Self>) {
        self.sig_pick = Some(pick);
        self.sig_source = None;
        cx.notify();
    }

    fn pick_account(&mut self, id: String, cx: &mut Context<Self>) {
        self.sig_account = Some(id);
        self.sig_pick = None;
        self.sig_source = None;
        cx.notify();
    }

    /// Changes one signature and saves it.
    fn change_signature(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut crate::settings::Signature),
    ) {
        self.owner.update(cx, |n, cx| {
            if let Some(signature) = n.settings.signatures.iter_mut().find(|s| s.id == id) {
                let before = signature.clone();
                change(signature);
                if *signature != before {
                    n.save_settings(cx);
                }
            }
        });
        cx.notify();
    }

    fn new_signature(&mut self, cx: &mut Context<Self>) {
        let Some((account, _)) = self.sig_account(cx) else {
            return;
        };
        let added = self.owner.update(cx, |n, cx| {
            let id = n.settings.add_signature(&account);
            if id.is_some() {
                n.save_settings(cx);
            }
            id
        });
        match added {
            Some(id) => {
                self.sig_mode = SigMode::Text;
                self.pick_signature(SigPick::Signature(id), cx);
                // Named first: the name field takes the keyboard.
                self.pending_focus = Some(self.sig_name.read(cx).focus_handle(cx));
            }
            None => self.owner.update(cx, |n, cx| {
                n.notice = Some(
                    format!(
                        "An account can have {} signatures.",
                        crate::settings::SIGNATURES_PER_ACCOUNT
                    )
                    .into(),
                );
                cx.notify();
            }),
        }
    }

    fn make_default_signature(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        let Some((account, _)) = self.sig_account(cx) else {
            return;
        };
        self.set(cx, move |n| {
            n.settings.set_default_signature(&account, id.as_deref())
        });
    }

    fn confirm_delete_signature(&mut self, cx: &mut Context<Self>) {
        if let Some((id, _)) = self.confirm_delete.take() {
            self.set(cx, |n| n.settings.delete_signature(&id));
            self.sig_pick = None;
            self.sig_source = None;
        }
        cx.notify();
    }

    fn cancel_delete_signature(&mut self, cx: &mut Context<Self>) {
        self.confirm_delete = None;
        cx.notify();
    }

    fn name_changed(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.sig_name_for.clone() else {
            return;
        };
        let name = crate::signature::clean_name(&self.sig_name.read(cx).text());
        self.change_signature(&id, cx, |s| s.name = name);
    }

    /// The name field holds the picked signature's name.
    fn sync_name(&mut self, editing: Option<&crate::settings::Signature>, cx: &mut Context<Self>) {
        let id = editing.map(|s| s.id.clone());
        if self.sig_name_for == id {
            return;
        }
        self.sig_name_for = id;
        let name = editing.map(|s| s.name.clone()).unwrap_or_default();
        self.sig_name
            .update(cx, |input, cx| input.set(name, usize::MAX, cx));
    }

    /// An account's photo and address in a field; with several accounts, a click opens the
    /// list to pick another (for `pick`).
    fn account_field(
        &self,
        t: &Theme,
        pick: AccountPick,
        email: &str,
        photo: Option<&std::sync::Arc<gpui::Image>>,
        several: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let face = super::menus::account_face(email, photo, 24.);
        let anchor = match pick {
            AccountPick::Signatures => self.sig_anchor.clone(),
            AccountPick::SendFrom => self.send_anchor.clone(),
        };
        div()
            .id(match pick {
                AccountPick::Signatures => "signature-account",
                AccountPick::SendFrom => "send-from-account",
            })
            .relative()
            .flex()
            .items_center()
            .gap(dp(10.))
            // As wide as the address, up to a limit (a longer one ends in "…").
            .max_w(dp(320.))
            .h(dp(36.))
            .pl(dp(6.))
            .pr(dp(10.))
            .rounded(dp(9.))
            .bg(t.hover)
            .border_1()
            .border_color(t.border)
            .child(face)
            .child(
                div()
                    .flex_initial()
                    .min_w(dp(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(email.to_string()),
            )
            .when(several, |d| {
                d.cursor_pointer()
                    .hover(|s| s.border_color(t.border_strong))
                    .press(t)
                    .child(icon("down", 14., t.text2))
                    .child(
                        gpui::canvas(
                            move |bounds, _, _| {
                                anchor.set((
                                    from_screen(bounds.origin.x),
                                    from_screen(bounds.origin.y + bounds.size.height),
                                    from_screen(bounds.size.width),
                                ));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_account_picker(pick, window, cx)
                    }))
            })
    }

    /// Account, chips, the picked signature's name and actions, and its editor.
    fn signatures(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((account, email)) = self.sig_account(cx) else {
            return vec![row(
                t,
                "No account yet",
                "Add an account to give it signatures.",
                div(),
            )];
        };
        let pick = self.sig_pick(&account, cx);
        let editing = self.sig_editing(cx);
        self.sync_name(editing.as_ref(), cx);
        let n = self.owner.read(cx);
        let several = n.signature_accounts().len() >= 2;
        let photo = n.photos.get(&account).cloned();
        let list: Vec<(String, String, bool)> = n
            .settings
            .signatures_of(&account)
            .map(|s| (s.id.clone(), s.name.clone(), s.shared))
            .collect();
        let default_id = n.settings.default_signature(&account).map(|s| s.id.clone());
        let hover = t.hover;

        // The account: its photo and address, and with several a list to pick another.
        let field = self.account_field(
            t,
            AccountPick::Signatures,
            &email,
            photo.as_ref(),
            several,
            cx,
        );
        let account_row = row(
            t,
            "Account",
            if several {
                "Each account has its signatures, and any shared with all."
            } else {
                ""
            },
            field,
        );

        // The chips: "No signature", each signature (the default marked), and New.
        let chip = |id: SharedString, label: String, on: bool, default: bool, shared: bool| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(dp(6.))
                .h(dp(28.))
                .px(dp(11.))
                .rounded_full()
                .border_1()
                .cursor_pointer()
                .text_size(dp(12.5))
                .font_weight(FontWeight::MEDIUM)
                .when(on, |d| {
                    d.bg(t.selected)
                        .border_color(t.violet.opacity(0.55))
                        .text_color(t.text)
                })
                .when(!on, |d| {
                    d.bg(t.hover)
                        .border_color(t.border)
                        .text_color(t.text2)
                        .hover(move |s| s.bg(hover).text_color(t.text))
                })
                .press(t)
                .when(default, |d| {
                    d.child(div().size(dp(6.)).rounded_full().bg(t.violet))
                })
                // Shared with every account.
                .when(shared, |d| {
                    d.child(icon("users", 12., if on { t.text } else { t.text3 }))
                })
                .child(label)
                .when(default, |d| d.child(meta("Default", t.text3)))
        };
        let none_is_default = default_id.is_none();
        // New signature first, in the accent: a frame and a soft fill of it.
        let violet = t.violet;
        let mut chips: Vec<AnyElement> = vec![
            div()
                .id("sig-new")
                .flex()
                .flex_none()
                .items_center()
                .h(dp(28.))
                .px(dp(11.))
                .rounded_full()
                .border_1()
                .border_color(violet.opacity(0.55))
                .bg(violet.opacity(0.12))
                .cursor_pointer()
                .text_size(dp(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(violet)
                .hover(move |s| s.bg(violet.opacity(0.2)).border_color(violet.opacity(0.75)))
                .press_soft()
                .child("New signature")
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.sig_dragged {
                        this.new_signature(cx)
                    }
                }))
                .into_any_element(),
            chip(
                "sig-none".into(),
                "No signature".into(),
                pick == SigPick::Nothing,
                none_is_default,
                false,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.sig_dragged {
                    this.pick_signature(SigPick::Nothing, cx)
                }
            }))
            .into_any_element(),
        ];
        for (id, name, shared) in &list {
            let on = pick == SigPick::Signature(id.clone());
            let default = default_id.as_ref() == Some(id);
            let picked = id.clone();
            chips.push(
                chip(
                    format!("sig-{id}").into(),
                    signature_name(name).to_string(),
                    on,
                    default,
                    *shared,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.sig_dragged {
                        this.pick_signature(SigPick::Signature(picked.clone()), cx)
                    }
                }))
                .into_any_element(),
            );
        }
        // One line, scrolled sideways; the chips fade out under an edge that has more past
        // it (in the card's colour), as the search panel's accounts do.
        let scroll = &self.sig_chips_scroll;
        let offset = from_screen(-scroll.offset().x);
        let max = from_screen(scroll.max_offset().width);
        let edge = |left: bool| {
            let clear = Hsla { a: 0., ..t.raised };
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(dp(40.))
                .when(left, |d| d.left_0().bg(gradient(90., t.raised, clear)))
                .when(!left, |d| d.right_0().bg(gradient(270., t.raised, clear)))
        };
        let chips_row = div()
            .relative()
            .child(
                div()
                    .id("sig-chips")
                    .flex()
                    .items_center()
                    .gap(dp(8.))
                    .px(dp(16.))
                    .py(dp(12.))
                    .overflow_x_scroll()
                    .track_scroll(scroll)
                    // Click and drag scrolls it too (a mouse has no sideways wheel).
                    .when(self.sig_drag.as_ref().is_some_and(|d| d.moved), |d| {
                        d.cursor(gpui::CursorStyle::ClosedHand)
                    })
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                            this.sig_dragged = false;
                            this.sig_drag = Some(crate::drag_scroll::DragScroll::start(
                                event.position.x,
                                &this.sig_chips_scroll,
                            ));
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(gpui::MouseButton::Left) {
                            this.sig_drag = None;
                            return;
                        }
                        let handle = this.sig_chips_scroll.clone();
                        if let Some(drag) = &mut this.sig_drag {
                            let moved = drag.follow(event.position.x, &handle);
                            this.sig_dragged |= drag.moved;
                            if moved || drag.moved {
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.sig_drag = None;
                            cx.notify();
                        }),
                    )
                    .on_mouse_up_out(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.sig_drag = None;
                            cx.notify();
                        }),
                    )
                    .on_scroll_wheel(cx.listener(
                        |_, event: &gpui::ScrollWheelEvent, window, cx| {
                            // A sideways swipe is the row's alone: the row has scrolled by now
                            // (GPUI runs its own scrolling first), and the page under it must not
                            // take the swipe's small vertical part and bob up and down.
                            let delta = event.delta.pixel_delta(window.line_height());
                            if delta.x.abs() > delta.y.abs() {
                                cx.stop_propagation();
                            }
                            cx.notify();
                        },
                    ))
                    .children(chips),
            )
            .when(offset > 0.5, |d| d.child(edge(true)))
            .when(max - offset > 0.5, |d| d.child(edge(false)))
            .into_any_element();

        let mut rows = vec![account_row, chips_row];
        match &editing {
            None => {
                let detail = if list.is_empty() {
                    "Messages from this account have no signature. Make one with New signature."
                } else {
                    "Messages from this account start without a signature. Pick one in the composer whenever you want one."
                };
                let control = if none_is_default {
                    pill(t, "Default", t.violet).into_any_element()
                } else {
                    button(t, ButtonKind::Secondary, "Make default", None)
                        .id("sig-none-default")
                        .press_soft()
                        .on_click(
                            cx.listener(|this, _, _, cx| this.make_default_signature(None, cx)),
                        )
                        .into_any_element()
                };
                rows.push(row(t, "No signature", detail, control));
            }
            Some(signature) => {
                rows.push(self.signature_header(t));
                // With several accounts: one signature for all of them.
                if several {
                    let (id, shared, from) =
                        (signature.id.clone(), signature.shared, account.clone());
                    rows.push(self.toggle(
                        t,
                        "sig-shared",
                        "Use in every account",
                        "The same signature in all your accounts. A change here shows in every one.",
                        shared,
                        cx,
                        move |n| n.settings.set_signature_shared(&id, !shared, &from),
                    ));
                }
                rows.push(self.signature_editor(t, signature, default_id.as_ref(), cx));
            }
        }
        rows
    }

    /// The picked signature's name: a small label, the field under it, full width.
    fn signature_header(&mut self, t: &Theme) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(dp(8.))
            .px(dp(16.))
            .py(dp(12.))
            .child(div().pl(dp(4.)).child(overline("NAME", t.text3)))
            .child(
                // The size of every text field (Add account's).
                div()
                    .flex()
                    .items_center()
                    .h(dp(40.))
                    .px(dp(12.))
                    .rounded(dp(10.))
                    .bg(t.hover)
                    .border_1()
                    .border_color(t.border)
                    .text_size(dp(14.))
                    .child(div().w_full().child(self.sig_name.clone())),
            )
            .into_any_element()
    }

    /// Make default (or the Default badge) and Delete, for the picked signature.
    fn signature_actions(
        &self,
        t: &Theme,
        signature: &crate::settings::Signature,
        default_id: Option<&String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_default = default_id == Some(&signature.id);
        let id = signature.id.clone();
        let delete = (signature.id.clone(), signature.name.clone());
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(dp(8.))
            .child(if is_default {
                pill(t, "Default", t.violet).into_any_element()
            } else {
                button(t, ButtonKind::Secondary, "Make default", None)
                    .id("sig-default")
                    .press_soft()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.make_default_signature(Some(id.clone()), cx)
                    }))
                    .into_any_element()
            })
            .child(
                div()
                    .id("sig-delete")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(dp(32.))
                    .rounded(dp(8.))
                    .border_1()
                    .border_color(t.border)
                    .cursor_pointer()
                    .hover({
                        let rose = t.rose;
                        move |s| s.bg(rose.opacity(0.1)).border_color(rose.opacity(0.35))
                    })
                    .press_soft()
                    .tooltip(tip(t.dark, "Delete signature", ""))
                    .child(icon("trash", 15., t.rose))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_delete = Some(delete.clone());
                        this.pending_focus = Some(this.dialog_focus.clone());
                        cx.notify();
                    })),
            )
    }

    /// Text · HTML · Preview, and the signature in that form.
    fn signature_editor(
        &mut self,
        t: &Theme,
        signature: &crate::settings::Signature,
        default_id: Option<&String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let actions = self.signature_actions(t, signature, default_id, cx);
        let mode = self.sig_mode;
        let switch = self.choice_with(
            t,
            "sig-mode",
            "",
            &["Text", "HTML", "Preview"],
            match mode {
                SigMode::Text => 0,
                SigMode::Html => 1,
                SigMode::Preview => 2,
            },
            cx,
            |this, i, cx| {
                this.sig_mode = [SigMode::Text, SigMode::Html, SigMode::Preview][i];
                this.sig_source = None;
                cx.notify();
            },
        );
        let hint = match mode {
            SigMode::Text => "Formatted like a message: ⌘B, ⌘I, ⌘U and ⌘K for links.",
            SigMode::Html => "Scripts, forms and unsafe links are taken out as it is saved.",
            SigMode::Preview => "Images are kept on this Mac.",
        };
        // In Preview, pictures not downloaded yet are fetched, and the Preview redrawn once
        // they arrive.
        let sources = crate::signature::image_sources(&signature.html);
        if mode == SigMode::Preview {
            let this = cx.entity().downgrade();
            crate::signature_images::ensure(sources.clone(), cx, move |cx| {
                this.update(cx, |_, cx| cx.notify()).ok();
            });
        }
        let refresh = (mode == SigMode::Preview && !sources.is_empty()).then(|| {
            button(t, ButtonKind::Ghost, "Refresh images", None)
                .id("sig-refresh-images")
                .press_soft()
                .on_click(cx.listener(move |_, _, _, cx| {
                    crate::signature_images::forget(&sources);
                    cx.notify();
                }))
        });
        let fits = crate::signature::fits_text_editor(&signature.html);
        let body = match mode {
            // The editor is a native web view: this element only reserves its space and
            // tells it where that space is each frame (see `sync_signature_editor`).
            SigMode::Text | SigMode::Html if mode == SigMode::Html || fits => {
                let editor = self.sig_editor.clone();
                div()
                    .id("sig-editor")
                    .key_context("Editor")
                    .track_focus(&self.sig_editor_focus)
                    .h(dp(SIG_EDITOR_HEIGHT))
                    .child(
                        gpui::canvas(
                            move |bounds, _, _| {
                                if let Some(editor) = &editor {
                                    editor.set_bounds(
                                        f32::from(bounds.origin.x) + 1.,
                                        f32::from(bounds.origin.y) + 1.,
                                        f32::from(bounds.size.width) - 2.,
                                        f32::from(bounds.size.height) - 2.,
                                    );
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    )
                    .into_any_element()
            }
            // Kept whole: what the text editor would drop is never loaded into it.
            SigMode::Text => div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(dp(12.))
                .h(dp(SIG_EDITOR_HEIGHT))
                .px(dp(24.))
                .text_color(t.text2)
                .child("This signature has HTML the text editor can't keep. Edit it in HTML.")
                .child(
                    button(t, ButtonKind::Secondary, "Edit in HTML", None)
                        .id("sig-to-html")
                        .press_soft()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sig_mode = SigMode::Html;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            SigMode::Html | SigMode::Preview => self.signature_preview(t, &signature.html),
        };
        div()
            .flex()
            .flex_col()
            .gap(dp(10.))
            .px(dp(16.))
            .pt(dp(10.))
            .pb(dp(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(dp(12.))
                    .child(switch)
                    .child(div().flex_1())
                    .children(refresh)
                    // Make default and Delete, on the switch's line.
                    .child(actions),
            )
            .child(
                div()
                    .rounded(dp(10.))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.raised)
                    .overflow_hidden()
                    .child(body),
            )
            // As far from the box as from the bottom of the group (16).
            .child(meta(hint, t.text3).mt(dp(6.)))
            .into_any_element()
    }

    /// The signature drawn natively, as the reader draws mail. Nothing is fetched: images
    /// are placeholders with their description.
    fn signature_preview(&self, t: &Theme, html: &str) -> AnyElement {
        let blocks = crate::rich::from_html(html);
        div()
            .id("sig-preview")
            .h(dp(SIG_EDITOR_HEIGHT))
            .overflow_y_scroll()
            .px(dp(20.))
            .py(dp(14.))
            .text_size(dp(14.))
            .line_height(dp(22.))
            .when(blocks.is_empty(), |d| {
                d.child(div().text_color(t.text3).child("This signature is empty."))
            })
            .children(blocks.iter().map(|block| preview_block(t, block)))
            .into_any_element()
    }

    /// The editor is wanted for the picked signature in Text (when it fits) or HTML, while
    /// Composing is shown and no dialog covers it: (signature id, mode).
    fn sig_editor_wanted(&self, cx: &App) -> Option<(String, SigMode)> {
        if self.tab != Tab::Composing
            || self.confirm_delete.is_some()
            || self.confirm_remove.is_some()
            || self.sig_mode == SigMode::Preview
        {
            return None;
        }
        let signature = self.sig_editing(cx)?;
        (self.sig_mode == SigMode::Html || crate::signature::fits_text_editor(&signature.html))
            .then_some((signature.id, self.sig_mode))
    }

    /// Creates, fills, shows or hides the signature editor to match what is picked.
    fn sync_signature_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(wanted) = self.sig_editor_wanted(cx) else {
            self.sig_editor_request = None;
            if std::mem::take(&mut self.sig_shown)
                && let Some(editor) = &self.sig_editor
            {
                editor.set_visible(false);
                editor.blur();
            }
            return;
        };
        if self.sig_editor.is_none() && !self.sig_editor_failed {
            match crate::editor::Request::poll(&mut self.sig_editor_request, window, cx) {
                std::task::Poll::Pending => return,
                std::task::Poll::Ready(Some(view)) => {
                    let incoming = view.events.clone();
                    self.sig_editor = Some(view);
                    cx.spawn(async move |this, cx| {
                        while let Some(event) = incoming.next().await {
                            if this
                                .update(cx, |this, cx| this.signature_editor_event(event, cx))
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                std::task::Poll::Ready(None) => self.sig_editor_failed = true,
            }
        }
        let Some(editor) = self.sig_editor.clone() else {
            return;
        };
        if !self.sig_editor_ready {
            return;
        }
        // Focus moved from the editor to one of the window's own fields: the web view must
        // give up the keyboard too, or typing would still go there.
        let focused = self.sig_editor_focus.is_focused(window);
        if self.sig_keys && !focused {
            editor.blur();
        }
        self.sig_keys = focused;
        let dark = self.owner.read(cx).dark;
        if self.sig_editor_dark != Some(dark) {
            let t = Theme::of(dark);
            let css = |color: Hsla| {
                let c = color.to_rgb();
                format!(
                    "rgba({},{},{},{:.3})",
                    (c.r * 255.).round(),
                    (c.g * 255.).round(),
                    (c.b * 255.).round(),
                    c.a
                )
            };
            editor.theme(serde_json::json!({
                "--bg": css(t.raised),
                "--text": css(t.text),
                "--dim": css(t.text3),
                "--accent": css(t.violet),
                "--line": css(t.border_strong),
                "--shadow": css(t.shadow),
                "--max": "none",
                "--pad": "12px",
            }));
            editor.placeholder("Write your signature…");
            self.sig_editor_dark = Some(dark);
        }
        if self.sig_loaded.as_ref() != Some(&wanted) {
            let html = self
                .owner
                .read(cx)
                .settings
                .signature(&wanted.0)
                .map(|s| s.html.clone())
                .unwrap_or_default();
            self.sig_session += 1;
            match wanted.1 {
                SigMode::Html => {
                    let text = match &self.sig_source {
                        Some((id, text)) if *id == wanted.0 => text.clone(),
                        _ => crate::signature::source_lines(&html),
                    };
                    editor.source(self.sig_session, &text);
                }
                _ => editor.load(self.sig_session, &html, "", false),
            }
            self.sig_loaded = Some(wanted);
        }
        editor.set_opaque(self.sig_painted);
        if !self.sig_shown {
            editor.set_visible(true);
            self.sig_shown = true;
        }
    }

    fn signature_editor_event(
        &mut self,
        event: crate::editor::EditorEvent,
        cx: &mut Context<Self>,
    ) {
        use crate::editor::EditorEvent;
        let loaded = self
            .sig_loaded
            .clone()
            .filter(|_| self.sig_editor_wanted(cx).as_ref() == self.sig_loaded.as_ref());
        match event {
            EditorEvent::Ready => {
                self.sig_editor_ready = true;
                self.sig_loaded = None;
                self.sig_editor_dark = None;
                self.sig_shown = false;
                self.sig_painted = false;
            }
            EditorEvent::Painted => {
                if !self.sig_painted {
                    self.sig_painted = true;
                    cx.notify();
                }
            }
            // What was typed is kept, cleaned (only what the text editor keeps, from there).
            EditorEvent::Content {
                session,
                html,
                edited: true,
                ..
            } if session == self.sig_session => {
                if let Some((id, SigMode::Text)) = loaded {
                    let html = crate::signature::clean_simple(&html);
                    self.change_signature(&id, cx, |s| s.html = html);
                }
            }
            EditorEvent::Source { session, text } if session == self.sig_session => {
                if let Some((id, SigMode::Html)) = loaded {
                    let html = crate::signature::clean(&text);
                    self.sig_source = Some((id.clone(), text));
                    self.change_signature(&id, cx, |s| s.html = html);
                }
            }
            // The page asks: it cannot read the clipboard itself.
            EditorEvent::PastePlain => {
                let text = cx.read_from_clipboard().and_then(|item| item.text());
                if let (Some(text), Some(editor)) = (text, &self.sig_editor) {
                    editor.insert_plain(&text);
                }
            }
            EditorEvent::Focused => {
                self.pending_focus = Some(self.sig_editor_focus.clone());
            }
            // The composer's keys (send, save, Escape…) mean nothing here.
            _ => {}
        }
        cx.notify();
    }

    /// Opens (or closes) the list of accounts under the account field.
    fn toggle_account_picker(
        &mut self,
        pick: AccountPick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = self.sig_picker.take() {
            super::menus::remove_popup(handle, cx);
            return;
        }
        let n = self.owner.read(cx);
        let selected = match pick {
            AccountPick::Signatures => self.sig_account(cx).map(|(id, _)| id),
            AccountPick::SendFrom => n.settings.default_account().map(str::to_string),
        }
        .unwrap_or_default();
        let accounts: Vec<super::menus::AccountChoice> = n
            .signature_accounts()
            .into_iter()
            .map(|(id, email)| super::menus::AccountChoice {
                photo: n.photos.get(&id).cloned(),
                on: id == selected,
                id,
                email,
            })
            .collect();
        let anchor = match pick {
            AccountPick::Signatures => self.sig_anchor.get(),
            AccountPick::SendFrom => self.send_anchor.get(),
        };
        self.open_list(
            ListPick::Account(pick),
            accounts,
            Vec::new(),
            anchor,
            window,
            cx,
        );
    }

    /// Opens a list under a field at `anchor` (left, bottom, width): accounts, or a
    /// choice's options (label, picked). Another list open closes instead.
    fn open_list(
        &mut self,
        pick: ListPick,
        accounts: Vec<super::menus::AccountChoice>,
        options: Vec<(String, bool)>,
        anchor: ChoiceAnchorPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = self.sig_picker.take() {
            super::menus::remove_popup(handle, cx);
            return;
        }
        let dark = self.owner.read(cx).dark;
        let (left, bottom, width) = anchor;
        let (width, height) = if options.is_empty() {
            (
                width.max(280.),
                accounts.len() as f32 * super::menus::ACCOUNT_ROW
                    + super::menus::ACCOUNT_LIST_CHROME,
            )
        } else {
            // As wide as the field, or the longest option with its padding and check.
            let longest = options
                .iter()
                .map(|(label, _)| label_width(cx, label, 13.).ceil())
                .fold(0., f32::max);
            (
                width.max(longest + OPTION_ROW_CHROME),
                options.len() as f32 * OPTION_ROW + super::menus::ACCOUNT_LIST_CHROME,
            )
        };
        let margin = super::menus::MENU_MARGIN;
        let origin = window.bounds().origin;
        let bounds = gpui::Bounds::new(
            gpui::point(
                origin.x + to_screen(left - margin),
                origin.y + to_screen(bottom + 4. - margin),
            ),
            gpui::size(
                to_screen(width + 2. * margin),
                to_screen(height + 2. * margin),
            ),
        );
        let owner = cx.weak_entity();
        let display_id = crate::popup::display_of(window, cx);
        let opened = crate::popup::open(cx, bounds, display_id, true, true, |window, cx| {
            cx.new(|cx| {
                // Closes on any click outside it (`popup::close_on_outside_click`).
                crate::popup::close_on_outside_click(window, cx, margin, AccountPicker::close);
                AccountPicker {
                    owner,
                    pick,
                    accounts,
                    options,
                    dark,
                }
            })
        });
        self.sig_picker = opened.ok();
    }

    /// The dialog over the window asking whether to delete a signature.
    fn delete_dialog(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (id, name) = self.confirm_delete.as_ref()?;
        let shared = self
            .owner
            .read(cx)
            .settings
            .signature(id)
            .is_some_and(|s| s.shared);
        let danger = div()
            .id("confirm-delete-signature")
            .flex()
            .flex_none()
            .items_center()
            .px(dp(14.))
            .py(dp(6.))
            .rounded(dp(9.))
            .bg(t.rose)
            .text_color(gpui::white())
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .child("Delete")
            .on_click(cx.listener(|this, _, _, cx| this.confirm_delete_signature(cx)));
        Some(
            div()
                .id("delete-signature-scrim")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(t.scrim)
                .occlude()
                .track_focus(&self.dialog_focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => this.cancel_delete_signature(cx),
                        "enter" => this.confirm_delete_signature(cx),
                        _ => {}
                    }
                }))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.cancel_delete_signature(cx)),
                )
                .child(
                    div()
                        .id("delete-signature")
                        .w(dp(400.))
                        .flex()
                        .flex_col()
                        .gap(dp(10.))
                        .p(dp(24.))
                        .rounded(dp(16.))
                        .bg(t.raised)
                        .border_1()
                        .border_color(t.border_strong)
                        .shadow(vec![shadow(
                            c(0x000000, if t.dark { 0.6 } else { 0.2 }),
                            24.,
                            60.,
                            -10.,
                        )])
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_size(dp(15.))
                                .line_height(dp(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Delete “{}”?", signature_name(name))),
                        )
                        .child(div().text_color(t.text2).child(if shared {
                            "It is shared, so every account loses it. Messages already sent \
                             and drafts keep it as they are."
                        } else {
                            "New messages can no longer use it. Messages already sent and \
                             drafts keep it as they are."
                        }))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(dp(8.))
                                .pt(dp(10.))
                                .child(
                                    button(t, ButtonKind::Secondary, "Cancel", None)
                                        .id("cancel-delete-signature")
                                        .press_soft()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_delete_signature(cx)
                                        })),
                                )
                                .child(danger),
                        ),
                )
                .into_any_element(),
        )
    }

    /// "Reset all shortcuts?": every key back as Nimbra came, in a dialog like Delete's.
    fn reset_shortcuts_dialog(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.confirm_reset_shortcuts {
            return None;
        }
        let changed = crate::shortcuts::current().len();
        let detail = if changed == 1 {
            "The one shortcut you changed goes back to its own keys.".to_string()
        } else {
            format!("The {changed} shortcuts you changed go back to their own keys.")
        };
        let danger = div()
            .id("confirm-reset-shortcuts")
            .flex()
            .flex_none()
            .items_center()
            .px(dp(14.))
            .py(dp(6.))
            .rounded(dp(9.))
            .bg(t.rose)
            .text_color(gpui::white())
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .child("Reset")
            .on_click(cx.listener(|this, _, _, cx| this.reset_all_shortcuts(cx)));
        Some(
            div()
                .id("reset-shortcuts-scrim")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(t.scrim)
                .occlude()
                .track_focus(&self.dialog_focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => this.cancel_reset_shortcuts(cx),
                        "enter" => this.reset_all_shortcuts(cx),
                        _ => {}
                    }
                }))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.cancel_reset_shortcuts(cx)),
                )
                .child(
                    div()
                        .id("reset-shortcuts-dialog")
                        .w(dp(400.))
                        .flex()
                        .flex_col()
                        .gap(dp(10.))
                        .p(dp(24.))
                        .rounded(dp(16.))
                        .bg(t.raised)
                        .border_1()
                        .border_color(t.border_strong)
                        .shadow(vec![shadow(
                            c(0x000000, if t.dark { 0.6 } else { 0.2 }),
                            24.,
                            60.,
                            -10.,
                        )])
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_size(dp(15.))
                                .line_height(dp(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Reset all shortcuts?"),
                        )
                        .child(div().text_color(t.text2).child(detail))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(dp(8.))
                                .pt(dp(10.))
                                .child(
                                    button(t, ButtonKind::Secondary, "Cancel", None)
                                        .id("cancel-reset-shortcuts")
                                        .press_soft()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_reset_shortcuts(cx)
                                        })),
                                )
                                .child(danger),
                        ),
                )
                .into_any_element(),
        )
    }

    fn cancel_reset_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.confirm_reset_shortcuts = false;
        cx.notify();
    }

    /// Every shortcut back as Nimbra came.
    fn reset_all_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.confirm_reset_shortcuts = false;
        self.ask = None;
        self.refused = None;
        self.apply_shortcuts(crate::shortcuts::Overrides::new(), cx);
    }

    fn notifications(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let n = self.owner.read(cx);
        let (on, sound, badge, pictures) = (
            n.settings.notifications,
            n.settings.notify_sound,
            n.settings.dock_badge,
            n.settings.notification_pictures,
        );
        // Said only when macOS is the reason nothing shows (read again on activation).
        const BLOCKED: &str = "Turned off for Nimbra in System Settings › Notifications.";
        let notify_row = self.toggle(
            t,
            "notify",
            "Notify me about new mail",
            if crate::notify::alerts_allowed() {
                ""
            } else {
                BLOCKED
            },
            on,
            cx,
            |n| n.settings.notifications = !n.settings.notifications,
        );
        // "Play a sound", and a button beside it that plays the sound now.
        let hover = t.hover;
        let label = div()
            .flex()
            .items_center()
            .gap(dp(6.))
            .child(div().font_weight(FontWeight::MEDIUM).child("Play a sound"))
            .child(
                div()
                    .id("preview-sound")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(dp(24.))
                    .rounded(dp(6.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(tip(t.dark, "Hear it", ""))
                    .child(icon("play", 12., t.text2))
                    .on_click(|_, _, _| crate::notify::preview_sound()),
            );
        let sound_row = if on {
            row_with(
                t,
                label.into_any_element(),
                "",
                switch(t, sound)
                    .id("sound")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set(cx, |n| n.settings.notify_sound = !n.settings.notify_sound)
                    })),
            )
        } else {
            // A sound belongs to a notification: with none, the switch is there but inert
            // (the preview still plays).
            row_with(
                t,
                label.into_any_element(),
                "",
                switch(t, sound).opacity(0.45).cursor_default(),
            )
        };
        // Like the sound, it belongs to a notification: inert while there are none.
        let pictures_row = if on {
            self.toggle(
                t,
                "notification-pictures",
                "Show sender pictures",
                "",
                pictures,
                cx,
                |n| n.settings.notification_pictures = !n.settings.notification_pictures,
            )
        } else {
            row(
                t,
                "Show sender pictures",
                "",
                switch(t, pictures).opacity(0.45).cursor_default(),
            )
        };
        let badge_row = self.toggle(
            t,
            "dock-badge",
            "Badge app icon",
            if crate::notify::badges_allowed() {
                ""
            } else {
                BLOCKED
            },
            badge,
            cx,
            |n| n.settings.dock_badge = !n.settings.dock_badge,
        );
        vec![group(
            t,
            None,
            vec![notify_row, sound_row, pictures_row, badge_row],
        )]
    }

    fn privacy(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let armed = self.is_armed("clear");
        let clear_detail = if self.owner.read(cx).apple.on {
            "Your mail stays on the server and downloads again as needed. What Nimbra keeps \
             from Apple Contacts is deleted too, and Apple Contacts is turned off."
        } else {
            "Your mail stays on the server and downloads again as needed."
        };
        let counting = self.owner.read(cx).settings.usage_counts;
        let usage_row = self.toggle(
            t,
            "usage-counts",
            "Anonymous usage counts",
            "Each launch sends one count with the app and macOS versions: no ID, no address, nothing about your mail. It tells us how many people use Nimbra.",
            counting,
            cx,
            |n| n.settings.usage_counts = !n.settings.usage_counts,
        );
        // How far back mail is kept here (and filled in, in the background).
        let keep_row = {
            use nimbra_core::mailstore::Window;
            const WINDOWS: [Window; 6] = Window::ALL;
            let owner = self.owner.read(cx);
            let keep = owner.settings.keep_mail;
            let hint = owner.kept_hint().unwrap_or_default();
            stacked_row(
                t,
                "Keep mail on this Mac for",
                &hint,
                self.choice_with(
                    t,
                    "keep-mail",
                    "",
                    &[
                        "3 months",
                        "6 months",
                        "1 year",
                        "2 years",
                        "5 years",
                        "Everything",
                    ],
                    WINDOWS.iter().position(|w| *w == keep).unwrap_or(2),
                    cx,
                    move |this, i, cx| {
                        this.owner
                            .update(cx, |n, cx| n.set_keep_mail(WINDOWS[i], cx));
                    },
                ),
            )
        };
        let fact = |name: &'static str, title: &'static str, text: &'static str| {
            div()
                .flex()
                .gap(dp(12.))
                .px(dp(16.))
                .py(dp(12.))
                // Level with the title's 18pt line.
                .child(div().pt(dp(1.)).child(icon(name, 16., t.violet)))
                .child(
                    div()
                        .flex_1()
                        .min_w(dp(0.))
                        .flex()
                        .flex_col()
                        .gap(dp(2.))
                        .child(div().font_weight(FontWeight::MEDIUM).child(title))
                        .child(meta(text, t.text3)),
                )
                .into_any_element()
        };
        let contacts = self.apple_contacts(t, cx);
        let mut out = vec![group(
            t,
            Some("Mail on this Mac"),
            vec![
                keep_row,
                row(
                    t,
                    "Clear mail kept on this Mac",
                    clear_detail,
                    button(
                        t,
                        ButtonKind::Secondary,
                        if armed {
                            "Click again to clear"
                        } else {
                            "Clear"
                        },
                        None,
                    )
                    .id("clear-store")
                    .press_soft()
                    .when(armed, |d| d.text_color(t.rose))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.arm("clear", cx) {
                            this.owner.update(cx, |n, cx| n.clear_local_mail(cx));
                        }
                    })),
                ),
            ],
        )];
        out.extend(contacts);
        out.push(self.picture_privacy(t, cx));
        out.extend([
            group(
                t,
                None,
                vec![
                    fact(
                        "lock",
                        "Encrypted on disk",
                        "Mail on this Mac is locked with a key kept only in your Keychain.",
                    ),
                    fact(
                        "key",
                        "Sign-ins in the Keychain",
                        "Passwords and sign-ins are never written to a file.",
                    ),
                    fact(
                        "mail",
                        "Only what it needs",
                        "Nimbra asks to read, organise and send. Deleting forever asks once.",
                    ),
                    fact(
                        "eye",
                        "Mail is shown safely",
                        "Scripts never run and links open in your browser. Remote images, which can tell senders you opened their mail, are your choice in Settings › Reading.",
                    ),
                ],
            ),
            group(t, None, vec![usage_row]),
        ]);
        out
    }

    fn shortcuts(
        &mut self,
        t: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use crate::shortcuts::{self, Section, TABLE};
        // The keyboard went elsewhere (a click outside the row): typing a key is over. Only
        // once it had arrived: a focus asked for while drawing comes a frame later.
        let focused = self.record_focus.is_focused(window);
        if self.record.is_some() && self.record_held && !focused {
            self.end_record(cx);
        }
        self.record_held = self.record.is_some() && focused;
        let now = shortcuts::current();
        // Typed in the search field: actions whose name has every word, in any order.
        let query = self.sc_search.read(cx).text().trim().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let found = |s: &crate::shortcuts::Shortcut| {
            let name = s.name.to_lowercase();
            words.iter().all(|w| name.contains(w))
        };
        let mut out: Vec<AnyElement> = Section::ALL
            .iter()
            .filter_map(|section| {
                let rows: Vec<_> = TABLE
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.section == *section && found(s))
                    .collect();
                if rows.is_empty() {
                    return None;
                }
                let count = rows.len();
                let rows = rows
                    .into_iter()
                    .enumerate()
                    .map(|(n, (i, s))| self.shortcut_row(t, i, s, &now, n + 1 == count, cx))
                    .collect();
                Some(group(t, Some(section.title()), rows))
            })
            .collect();
        // Nothing by that name: said in a card like the lists, so the page keeps its shape.
        if out.is_empty() {
            out.push(group(
                t,
                None,
                vec![
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(dp(6.))
                        .px(dp(16.))
                        .py(dp(28.))
                        .child(icon("search", 20., t.text3))
                        .child(
                            div()
                                .mt(dp(4.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text)
                                .child("No matching shortcuts"),
                        )
                        .child(meta(
                            format!("Nothing is called “{query}”. Try another word."),
                            t.text3,
                        ))
                        .into_any_element(),
                ],
            ));
        }
        let changed_count = shortcuts::current().len();
        let searching = !words.is_empty();
        out.insert(
            0,
            div()
                .flex()
                .items_center()
                .gap(dp(12.))
                // Finds actions by name, framed as Settings' other fields are.
                .child(
                    div()
                        .flex_1()
                        .min_w(dp(0.))
                        .flex()
                        .items_center()
                        .gap(dp(8.))
                        // The size of every text field (Add account's).
                        .h(dp(40.))
                        .px(dp(12.))
                        .rounded(dp(10.))
                        .bg(t.hover)
                        .border_1()
                        .border_color(t.border)
                        .text_size(dp(14.))
                        .child(icon("search", 15., t.text3))
                        .child(div().flex_1().min_w(dp(0.)).child(self.sc_search.clone()))
                        .when(searching, |d| {
                            d.child(
                                div()
                                    .id("sc-search-clear")
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .size(dp(20.))
                                    .rounded(dp(5.))
                                    .cursor_pointer()
                                    .hover({
                                        let hover = t.selected;
                                        move |d| d.bg(hover)
                                    })
                                    .tooltip(tip(t.dark, "Clear", ""))
                                    .child(icon("x", 12., t.text3))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sc_search.update(cx, |input, cx| {
                                            input.set(String::new(), 0, cx)
                                        });
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .into_any_element(),
        );
        out.insert(
            1,
            div()
                .px(dp(4.))
                .mt(dp(-8.))
                .child(meta(
                    "Click a shortcut to change it. Esc cancels.".to_string(),
                    t.text3,
                ))
                .into_any_element(),
        );
        // At the end of the page: every shortcut back as it came.
        out.push(
            div()
                .flex()
                .child(
                    // Asks first; with nothing changed there is nothing to reset.
                    button(t, ButtonKind::Secondary, "Reset all shortcuts", None)
                        .id("reset-shortcuts")
                        .press(t)
                        .when(changed_count == 0, |d| d.opacity(0.5).cursor_default())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if changed_count > 0 {
                                this.confirm_reset_shortcuts = true;
                                this.pending_focus = Some(this.dialog_focus.clone());
                                cx.notify();
                            }
                        })),
                )
                .into_any_element(),
        );
        out
    }

    /// One action's row: its name, its keys (click to type new ones), a reset when they
    /// are not its own, and under it the question or refusal about a key typed for it.
    fn shortcut_row(
        &self,
        t: &Theme,
        i: usize,
        s: &'static crate::shortcuts::Shortcut,
        now: &crate::shortcuts::Overrides,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::shortcuts;
        let id = s.id;
        let recording = self.record.as_ref().filter(|r| r.id == id);
        let keys = shortcuts::keys_in(now, s);
        let caps = shortcuts::compact(&keys);
        // The keys sit in a field of their own, one shape whatever it holds: the keys, "No
        // key", or the key being typed (violet). Same border in every state, so nothing jumps.
        let field = |border: Hsla| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(dp(6.))
                .min_h(dp(28.))
                .px(dp(6.))
                .rounded(dp(8.))
                .border_1()
                .border_color(border)
                .bg(t.hover)
        };
        let keys_area: AnyElement = match recording {
            // The key typed so far shows as it will be kept (a second letter in a moment
            // makes it two steps, G then I).
            Some(record) => match &record.first {
                Some(first) => field(t.violet)
                    .bg(t.selected)
                    .child(kbd(t, &shortcuts::glyph(first)))
                    .into_any_element(),
                None => field(t.violet)
                    .bg(t.selected)
                    .px(dp(10.))
                    .child(meta("Type a shortcut".to_string(), t.text))
                    .into_any_element(),
            },
            None => {
                let strong = t.border_strong;
                field(t.border)
                    .id(("sc-keys", i))
                    .cursor_pointer()
                    .hover(move |d| d.border_color(strong))
                    .press(t)
                    .when(caps.is_empty(), |d| {
                        d.px(dp(10.)).child(meta("No key".to_string(), t.faint))
                    })
                    .children(caps.iter().enumerate().flat_map(|(n, cap)| {
                        let slash =
                            (n > 0).then(|| meta("/".to_string(), t.text3).into_any_element());
                        slash
                            .into_iter()
                            .chain(std::iter::once(kbd(t, cap).into_any_element()))
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_record(id, window, cx);
                    }))
                    .into_any_element()
            }
        };
        let changed = shortcuts::changed(now, id) && recording.is_none();
        let line = div()
            .flex()
            .items_center()
            .gap(dp(8.))
            .min_h(dp(48.))
            .px(dp(16.))
            .py(dp(8.))
            .child(div().flex_1().text_color(t.text2).child(s.name))
            .when(changed, |d| {
                let back = shortcuts::compact(&shortcuts::defaults(id)).join(" / ");
                d.child(
                    icon_button(t, "reload")
                        .size(dp(28.))
                        .id(("sc-reset", i))
                        .press(t)
                        .tooltip(tip(t.dark, "Reset", back))
                        .on_click(cx.listener(move |this, _, _, cx| this.reset_one(id, cx))),
                )
            })
            .child(keys_area);
        let ask = self.ask.as_ref().filter(|a| a.id == id).map(|ask| {
            let key = ask
                .keys
                .iter()
                .map(|k| shortcuts::glyph(k))
                .collect::<Vec<_>>()
                .join(" / ");
            let all: Vec<&str> = ask
                .losers
                .iter()
                .filter_map(|l| shortcuts::find(l))
                .map(|l| l.name)
                .collect();
            // Two names at most, then how many more: G alone is the start of every Go to.
            let names = match all.as_slice() {
                [one] => one.to_string(),
                [one, two] => format!("{one} and {two}"),
                [one, two, rest @ ..] => format!("{one}, {two} and {} more", rest.len()),
                [] => String::new(),
            };
            let question = if ask.reset {
                format!("Its keys ({key}) are used by {names} now. Take them back?")
            } else {
                format!("{key} is used by {names}. Replace it?")
            };
            // A band across the card, its words in line with the row's name; under the
            // card's last row it follows the card's rounded corners.
            div()
                .flex()
                .items_center()
                .gap(dp(10.))
                .px(dp(16.))
                .py(dp(10.))
                .when(last, |d| d.rounded_b(dp(13.)))
                .bg(t.selected)
                // The words wrap within the row; the buttons keep their size.
                .child(
                    div()
                        .flex_1()
                        .min_w(dp(0.))
                        .text_color(t.text)
                        .child(question),
                )
                // Cancel (✕) and Replace (✓), as icons, each named by its tooltip.
                .child(
                    // Framed as the secondary buttons are.
                    div()
                        .id(("sc-cancel", i))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(dp(30.))
                        .rounded(dp(8.))
                        .cursor_pointer()
                        .bg(t.hover)
                        .border_1()
                        .border_color(t.border_strong)
                        .hover({
                            let (selected, strong) = (t.selected, t.border_strong);
                            move |d| d.bg(selected).border_color(strong)
                        })
                        .press(t)
                        .child(icon("x", 15., t.text))
                        .tooltip(tip(t.dark, "Cancel", ""))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.ask = None;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id(("sc-replace", i))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(dp(30.))
                        .rounded(dp(8.))
                        .cursor_pointer()
                        .bg(crate::ui::primary_fill(0.))
                        .hover(|d| d.bg(crate::ui::primary_fill(1.)))
                        .press_soft()
                        .child(icon("done", 16., gpui::white()))
                        .tooltip(tip(t.dark, "Replace", ""))
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_ask(cx))),
                )
        });
        let refused = self
            .refused
            .as_ref()
            .filter(|(r, _)| *r == id)
            .map(|(_, why)| {
                div()
                    .mx(dp(16.))
                    .mb(dp(10.))
                    .child(meta(why.to_string(), t.rose))
            });
        div()
            .flex()
            .flex_col()
            .child(line)
            .children(ask)
            .children(refused)
            .into_any_element()
    }

    /// Starts typing a key for `id`: the app's keys are let go meanwhile, so ⌘R or E is
    /// taken as the new key rather than done.
    fn start_record(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.ask = None;
        self.refused = None;
        self.record = Some(Record { id, first: None });
        self.record_epoch += 1;
        cx.clear_key_bindings();
        window.focus(&self.record_focus);
        cx.notify();
    }

    /// Stops typing a key, if one is being typed, and binds the app's keys again.
    fn end_record(&mut self, cx: &mut Context<Self>) {
        if self.record.take().is_some() {
            self.record_epoch += 1;
            crate::apply_shortcuts(cx);
            cx.notify();
        }
    }

    /// A key pressed while one is being typed.
    fn record_key(&mut self, keystroke: &gpui::Keystroke, cx: &mut Context<Self>) {
        use crate::shortcuts;
        let Some(record) = self.record.clone() else {
            return;
        };
        let m = keystroke.modifiers;
        let plain = !m.platform && !m.control && !m.alt && !m.function;
        if plain && !m.shift && keystroke.key == "escape" {
            self.end_record(cx);
            return;
        }
        let Some(step) = shortcuts::normalize(&keystroke.unparse()) else {
            return;
        };
        let needs_chord = shortcuts::find(record.id).is_some_and(shortcuts::needs_chord);
        match record.first {
            // G, then I: the second step of a two-step key.
            Some(first) if plain => self.commit_key(record.id, format!("{first} {step}"), cx),
            // A plain letter may start a two-step key: it waits a moment for a second.
            None if plain && !needs_chord => {
                self.record = Some(Record {
                    id: record.id,
                    first: Some(step),
                });
                self.record_epoch += 1;
                let epoch = self.record_epoch;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(800))
                        .await;
                    this.update(cx, |this, cx| {
                        if this.record_epoch == epoch
                            && let Some(Record {
                                id,
                                first: Some(first),
                            }) = this.record.clone()
                        {
                            this.commit_key(id, first, cx);
                        }
                    })
                    .ok();
                })
                .detach();
                cx.notify();
            }
            _ => self.commit_key(record.id, step, cx),
        }
    }

    /// The key typed for `id`: given at once, asked about when another action has it, or
    /// refused when it cannot be one.
    fn commit_key(&mut self, id: &'static str, key: String, cx: &mut Context<Self>) {
        use crate::shortcuts::{self, Taken};
        self.end_record(cx);
        let Some(shortcut) = shortcuts::find(id) else {
            return;
        };
        if !shortcuts::fits(shortcut, &key) {
            self.refused = Some((
                id,
                "Use a key with ⌘ or ⌃ here, so it never types into your message.".into(),
            ));
            cx.notify();
            return;
        }
        let now = shortcuts::current();
        match shortcuts::taken(&now, id, &key, &crate::fixed_keys()) {
            Taken::Fixed(name) => {
                self.refused = Some((
                    id,
                    format!(
                        "{} is {name}, which can't be changed.",
                        shortcuts::glyph(&key)
                    )
                    .into(),
                ));
                cx.notify();
            }
            Taken::Used(losers) => {
                self.ask = Some(Ask {
                    id,
                    keys: vec![key],
                    losers,
                    reset: false,
                });
                cx.notify();
            }
            Taken::Free | Taken::Own => {
                let next = shortcuts::replace(&now, id, &key);
                self.apply_shortcuts(next, cx);
            }
        }
    }

    /// Reset on a row: its own keys again, asking first when another action has one now.
    fn reset_one(&mut self, id: &'static str, cx: &mut Context<Self>) {
        use crate::shortcuts;
        self.refused = None;
        let now = shortcuts::current();
        let keys = shortcuts::defaults(id);
        let losers = shortcuts::losers(&now, id, &keys);
        if losers.is_empty() {
            self.ask = None;
            self.apply_shortcuts(shortcuts::reset_taking(&now, id), cx);
        } else {
            self.ask = Some(Ask {
                id,
                keys,
                losers,
                reset: true,
            });
            cx.notify();
        }
    }

    /// Replace (or take back) in the question: the key moves, and the other actions lose it.
    fn confirm_ask(&mut self, cx: &mut Context<Self>) {
        use crate::shortcuts;
        let Some(ask) = self.ask.take() else {
            return;
        };
        let now = shortcuts::current();
        let next = if ask.reset {
            shortcuts::reset_taking(&now, ask.id)
        } else {
            shortcuts::replace(&now, ask.id, &ask.keys[0])
        };
        self.apply_shortcuts(next, cx);
    }

    /// Puts `next` in effect: kept on this Mac, bound, in the menu bar, and shown in the
    /// main window (the ? sheet, tooltips).
    fn apply_shortcuts(&mut self, next: crate::shortcuts::Overrides, cx: &mut Context<Self>) {
        crate::shortcuts::set_current(next);
        cx.background_spawn(async { crate::shortcuts::save() })
            .detach();
        crate::apply_shortcuts(cx);
        self.owner.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn about(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let n = self.owner.read(cx);
        let (update_ready, update_checking, update_status) = (
            n.update_ready.clone(),
            n.update_checking,
            n.update_status.clone(),
        );
        vec![
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(dp(14.))
                .child(
                    div()
                        .size(dp(ABOUT_ICON))
                        // The glow follows the icon's own shape, which the image brings.
                        .rounded(dp(ABOUT_ICON / 4.))
                        .shadow(vec![shadow(c(0x8b7cff, 0.45), 14., 40., -6.)])
                        // The icon as macOS shows it in the same appearance.
                        .child(
                            gpui::img(if t.dark {
                                APP_ICON_DARK.clone()
                            } else {
                                APP_ICON.clone()
                            })
                            .size_full(),
                        ),
                )
                .child(serif("Nimbra", 44., t.text))
                .child(meta(
                    // The version, and what the last check for a new one found.
                    match &update_status {
                        Some(status) => {
                            format!("Version {} · {status}", env!("CARGO_PKG_VERSION"))
                        }
                        None => format!("Version {}", env!("CARGO_PKG_VERSION")),
                    },
                    t.text3,
                ))
                .child(
                    div()
                        .flex()
                        .gap(dp(8.))
                        .pt(dp(4.))
                        // Check for a new version now, or restart into the one that is ready.
                        .child(match &update_ready {
                            Some(_) => crate::ui::glow(
                                button(t, ButtonKind::Primary, "Restart to update", None)
                                    .id("about-update")
                                    .press_soft()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.owner.update(cx, |n, cx| n.restart_to_update(cx));
                                    })),
                                "about-update",
                                true,
                            )
                            .into_any_element(),
                            None => button(
                                t,
                                ButtonKind::Secondary,
                                if update_checking {
                                    "Checking…"
                                } else {
                                    "Check for updates"
                                },
                                None,
                            )
                            .id("about-update")
                            .press_soft()
                            .when(update_checking, |b| b.opacity(0.6))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.owner.update(cx, |n, cx| n.check_for_updates(cx));
                            }))
                            .into_any_element(),
                        })
                        .child(
                            button(t, ButtonKind::Secondary, "Visit website", None)
                                .id("about-homepage")
                                .press_soft()
                                .on_click(|_, _, cx| cx.open_url(HOMEPAGE)),
                        ),
                )
                // The site's policies, as small links.
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(dp(8.))
                        .text_size(dp(12.))
                        .text_color(t.text3)
                        .child(about_link(t, "about-privacy", "Privacy", PRIVACY))
                        .child("·")
                        .child(about_link(t, "about-terms", "Terms", TERMS)),
                )
                .into_any_element(),
        ]
    }
}

/// Nimbra's site and its policies, linked from About.
const HOMEPAGE: &str = "https://nimbra.me";
const PRIVACY: &str = "https://nimbra.me/privacy";
const TERMS: &str = "https://nimbra.me/terms";

/// A small text link that opens `url` in the browser.
fn about_link(
    t: &Theme,
    id: &'static str,
    label: &'static str,
    url: &'static str,
) -> impl IntoElement {
    let bright = t.text;
    div()
        .id(id)
        .cursor_pointer()
        .hover(move |s| s.text_color(bright).underline())
        .child(label)
        .on_click(move |_, _, cx| cx.open_url(url))
}

/// How wide `text` is in the app's medium-weight sans at `size` points.
fn label_width(cx: &App, text: &str, size: f32) -> f32 {
    let system = cx.text_system();
    let mut font = gpui::font(crate::theme::SANS);
    font.weight = FontWeight::MEDIUM;
    let font_id = system.resolve_font(&font);
    text.chars()
        .map(|c| {
            system
                .advance(font_id, px(size), c)
                .map_or(size * 0.55, |a| f32::from(a.width))
        })
        .sum()
}

/// Running as Nimbra.app, which is what macOS registers handlers and defaults for.
fn bundled() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::notify::available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// A source's name, and what it sends where.
fn source_words(source: nimbra_core::avatars::Source) -> (&'static str, &'static str) {
    use nimbra_core::avatars::Source;
    match source {
        Source::Apple => (
            "Apple Contacts",
            "The photo on a person's card in your contacts. Read on this Mac and never sent \
             anywhere.",
        ),
        Source::Business => (
            "Business Logos",
            "A company's own logo, only on mail proven to come from it.",
        ),
        Source::Gravatar => (
            "Gravatar",
            "The picture people set on Gravatar. Gravatar gets a hash of their address, \
             which can be matched to it, and your IP address.",
        ),
        Source::Website => (
            "Website Icons",
            "The icon of the sender's company website. That website sees your IP address.",
        ),
    }
}

/// A source of profile pictures being dragged to another place in Settings › Appearance,
/// and what follows the pointer meanwhile.
#[derive(Clone)]
struct DraggedSource {
    id: String,
    label: &'static str,
    dark: bool,
    /// How far into the row it was picked up (often at the grip, its far end): the card
    /// ends there, its own grip under the pointer, instead of at the row's start.
    grabbed_at: gpui::Pixels,
}

impl Render for DraggedSource {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::of(self.dark);
        div()
            .flex()
            .justify_end()
            .w((self.grabbed_at + px(20.)).max(px(220.)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(dp(10.))
                    .px(dp(12.))
                    .py(dp(8.))
                    .rounded(dp(10.))
                    .bg(t.raised)
                    .border_1()
                    .border_color(t.border_strong)
                    .shadow(vec![shadow(t.shadow, 8., 24., -6.)])
                    .font_family(crate::theme::SANS)
                    .text_size(dp(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text)
                    .cursor(gpui::CursorStyle::ClosedHand)
                    .child(self.label)
                    .child(icon("grip", 16., t.text3)),
            )
    }
}

/// An account being dragged to another place in Settings › Accounts, and what follows the
/// pointer meanwhile.
#[derive(Clone)]
struct DraggedAccount {
    id: String,
    email: String,
    initials: String,
    dark: bool,
}

impl Render for DraggedAccount {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::of(self.dark);
        div()
            .flex()
            .items_center()
            .gap(dp(10.))
            .px(dp(12.))
            .py(dp(8.))
            .rounded(dp(10.))
            .bg(t.raised)
            .border_1()
            .border_color(t.border_strong)
            .shadow(vec![shadow(t.shadow, 8., 24., -6.)])
            .font_family(crate::theme::SANS)
            .text_size(dp(13.))
            .text_color(t.text)
            .cursor(gpui::CursorStyle::ClosedHand)
            .child(avatar(
                crate::data::tone_for(&self.email),
                &self.initials,
                24.,
            ))
            .child(self.email.clone())
    }
}

/// Where an account's mail comes from, for the logo at the end of its row.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Provider {
    Gmail,
    Microsoft,
    Other,
}

/// The account's provider, and the words for its tooltip.
fn provider_of(account: &crate::settings::AccountRef) -> (Provider, String) {
    let Some(servers) = &account.servers else {
        return (Provider::Gmail, "Gmail".into());
    };
    let host = servers.imap.host.to_lowercase();
    if account.oauth.as_deref() == Some("microsoft")
        || host.ends_with("outlook.com")
        || host.ends_with("office365.com")
    {
        (Provider::Microsoft, "Microsoft · Outlook".into())
    } else if host == "imap.gmail.com" || host == "imap.googlemail.com" {
        (Provider::Gmail, "Gmail · IMAP".into())
    } else {
        (Provider::Other, format!("IMAP · {}", servers.imap.host))
    }
}

/// Gmail's "M" in its colours: a PNG made from `assets/gmail.svg`
/// (`rsvg-convert -w 64 assets/gmail.svg -o assets/gmail.png`), as GPUI draws an SVG
/// image with its red and blue swapped.
static GMAIL_LOGO: std::sync::LazyLock<std::sync::Arc<gpui::Image>> =
    std::sync::LazyLock::new(|| crate::ui::png(include_bytes!("../assets/gmail.png")));

/// The provider's logo, about `size` wide.
fn provider_logo(t: &Theme, kind: Provider, size: f32) -> AnyElement {
    match kind {
        Provider::Gmail => gpui::img(GMAIL_LOGO.clone())
            .w(dp(size))
            .h(dp(size * 0.75))
            .into_any_element(),
        // Microsoft's four squares.
        Provider::Microsoft => {
            let side = (size - 1.) / 2.;
            let square = |hex: u32| div().size(dp(side)).bg(c(hex, 1.));
            div()
                .flex()
                .flex_col()
                .gap(dp(1.))
                .child(
                    div()
                        .flex()
                        .gap(dp(1.))
                        .child(square(0xf25022))
                        .child(square(0x7fba00)),
                )
                .child(
                    div()
                        .flex()
                        .gap(dp(1.))
                        .child(square(0x00a4ef))
                        .child(square(0xffb900)),
                )
                .into_any_element()
        }
        Provider::Other => icon("mail", size, t.text2).into_any_element(),
    }
}

/// What the list of accounts under an account field picks.
#[derive(Clone, Copy, PartialEq)]
enum AccountPick {
    /// The account whose signatures Settings › Composing shows.
    Signatures,
    /// The account new messages are sent from (`Settings::default_account`).
    SendFrom,
}

/// A choice's own `pick`, run with the option's index.
type OptionPick = std::rc::Rc<dyn Fn(&mut SettingsWindow, usize, &mut Context<SettingsWindow>)>;

/// Where a list field is in the window (left, bottom, width), set as it draws.
type ChoiceAnchorPlace = (f32, f32, f32);
type ChoiceAnchor = std::rc::Rc<std::cell::Cell<ChoiceAnchorPlace>>;

/// A row of a choice's list: its height, and what it has besides the label (its padding,
/// 8 a side, the check, 14, and the gap before it, 10, inside the list's own 4 and 1).
const OPTION_ROW: f32 = 32.;
const OPTION_ROW_CHROME: f32 = 2. * 8. + 10. + 14. + 2. * (4. + 1.);

/// What a list under a Settings field picks.
#[derive(Clone)]
enum ListPick {
    Account(AccountPick),
    Option(OptionPick),
}

/// The list under a field in Settings (an account field, or a choice too wide for its row):
/// a window of its own, like the menus, so it can hang over the signature editor (a native
/// view).
pub(super) struct AccountPicker {
    owner: gpui::WeakEntity<SettingsWindow>,
    pick: ListPick,
    accounts: Vec<super::menus::AccountChoice>,
    /// A choice's options (label, picked), when it lists those.
    options: Vec<(String, bool)>,
    dark: bool,
}

impl AccountPicker {
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.owner
            .update(cx, |settings, _| settings.sig_picker = None)
            .ok();
        window.remove_window();
    }
}

impl Render for AccountPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Every window draws at the interface zoom.
        crate::ui::apply_zoom(window);
        let t = Theme::of(self.dark);
        if let ListPick::Option(pick) = &self.pick {
            let hover = t.hover;
            let rows: Vec<Stateful<Div>> = self
                .options
                .iter()
                .enumerate()
                .map(|(i, (label, on))| {
                    let pick = pick.clone();
                    div()
                        .id(("picker-option", i))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(dp(10.))
                        .h(dp(OPTION_ROW))
                        .px(dp(8.))
                        .rounded(dp(7.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .press(&t)
                        .child(
                            div()
                                .flex_1()
                                .min_w(dp(0.))
                                .whitespace_nowrap()
                                .child(label.clone()),
                        )
                        .when(*on, |d| d.child(icon("done", 14., t.violet)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let pick = pick.clone();
                            this.owner
                                .update(cx, |settings, cx| pick(settings, i, cx))
                                .ok();
                            this.close(window, cx);
                        }))
                })
                .collect();
            return super::menus::account_list(&t, rows);
        }
        let ListPick::Account(pick) = self.pick.clone() else {
            unreachable!()
        };
        let rows = self.accounts.iter().enumerate().map(|(i, account)| {
            let picked = account.id.clone();
            super::menus::account_row(&t, ("picker-account", i), account).on_click(cx.listener(
                move |this, _, window, cx| {
                    let picked = picked.clone();
                    this.owner
                        .update(cx, |settings, cx| match pick {
                            AccountPick::Signatures => settings.pick_account(picked, cx),
                            AccountPick::SendFrom => settings
                                .owner
                                .update(cx, |n, cx| n.set_default_account(picked, cx)),
                        })
                        .ok();
                    this.close(window, cx);
                },
            ))
        });
        super::menus::account_list(&t, rows)
    }
}

/// One block of a signature's Preview: the reader's look, without its selection and links
/// (nothing in Settings opens a link), and images as placeholders.
fn preview_block(t: &Theme, block: &Block) -> AnyElement {
    let highlights: Vec<_> = block
        .spans
        .iter()
        .map(|span| {
            let style = gpui::HighlightStyle {
                font_weight: span.bold.then_some(FontWeight::SEMIBOLD),
                font_style: span.italic.then_some(gpui::FontStyle::Italic),
                color: span.link.is_some().then_some(t.violet),
                background_color: span.code.then_some(t.hover),
                underline: span.link.is_some().then(|| gpui::UnderlineStyle {
                    thickness: px(1.),
                    color: Some(t.violet.opacity(0.5)),
                    wavy: false,
                }),
                ..Default::default()
            };
            (span.range.clone(), style)
        })
        .collect();
    let text = || StyledText::new(block.text.clone()).with_highlights(highlights.clone());
    let element = match &block.kind {
        Kind::Paragraph => div().child(text()),
        Kind::Heading(level) => {
            let size = match level {
                1 => 20.,
                2 => 17.,
                _ => 15.,
            };
            div()
                .text_size(dp(size))
                .line_height(dp(size * 1.35))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text())
        }
        Kind::Item { marker, depth } => div()
            .flex()
            .gap(dp(10.))
            .pl(dp(4. + 20. * *depth as f32))
            .child(
                div()
                    .flex_none()
                    .min_w(dp(14.))
                    .text_color(t.text3)
                    .child(marker.clone()),
            )
            .child(div().flex_1().min_w(dp(0.)).child(text())),
        Kind::Code => div()
            .font_family(crate::theme::MONO)
            .text_size(dp(12.5))
            .child(text()),
        Kind::Rule => div().h(dp(1.)).my(dp(6.)).bg(t.border),
        Kind::Image { src, .. } if let Some(image) = crate::signature_images::image(src) => {
            div().py(dp(2.)).child(
                gpui::img(image)
                    .max_w_full()
                    .max_h(dp(160.))
                    .object_fit(gpui::ObjectFit::ScaleDown),
            )
        }
        Kind::Image { alt, .. } => div()
            .flex()
            .items_center()
            .gap(dp(8.))
            .py(dp(2.))
            .text_size(dp(12.))
            .text_color(t.text3)
            .child(icon("image", 14., t.text3))
            .child(if alt.is_empty() {
                "Image".to_string()
            } else {
                format!("Image: {alt}")
            }),
    };
    if block.quote > 0 {
        div()
            .pl(dp(12.))
            .border_l_2()
            .border_color(t.border_strong)
            .text_color(t.text3)
            .child(element)
            .into_any_element()
    } else {
        element.into_any_element()
    }
}

#[cfg(test)]
mod provider_tests {
    use super::*;
    use crate::servers::{Security, Server, Servers};

    fn account(host: Option<&str>, oauth: Option<&str>) -> crate::settings::AccountRef {
        let server = |host: &str| Server {
            host: host.into(),
            port: 993,
            security: Security::Tls,
        };
        crate::settings::AccountRef {
            id: "a".into(),
            email: "a@example.com".into(),
            servers: host.map(|host| Servers {
                username: "a@example.com".into(),
                imap: server(host),
                smtp: server(host),
            }),
            oauth: oauth.map(str::to_string),
        }
    }

    #[test]
    fn each_account_shows_where_its_mail_comes_from() {
        assert_eq!(provider_of(&account(None, None)).0, Provider::Gmail);
        assert_eq!(
            provider_of(&account(Some("imap.gmail.com"), None)).0,
            Provider::Gmail
        );
        assert_eq!(
            provider_of(&account(Some("outlook.office365.com"), Some("microsoft"))).0,
            Provider::Microsoft
        );
        let zoho = provider_of(&account(Some("imap.zoho.com"), None));
        assert_eq!(zoho, (Provider::Other, "IMAP · imap.zoho.com".to_string()));
    }
}

/// A key being typed in Settings › Shortcuts, for `id`: `first` is the step typed so far
/// of a two-step key (G, then I).
#[derive(Clone)]
struct Record {
    id: &'static str,
    first: Option<String>,
}

/// A question before keys move to `id` from `losers`: a new key, or its own keys back
/// (`reset`).
struct Ask {
    id: &'static str,
    keys: Vec<String>,
    losers: Vec<&'static str>,
    reset: bool,
}
