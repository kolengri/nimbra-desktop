//! The mail window without a mouse: which pane has the keys, the sidebar's rows in the
//! order the arrows walk them, picking threads with Shift, and the shortcuts sheet.

use crate::mail::View;

/// Where Up, Down, Enter and Escape go.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pane {
    List,
    Sidebar,
}

/// A sidebar row the keyboard can stop on.
#[derive(Clone, PartialEq, Debug)]
pub enum Row {
    Search,
    AllInboxes,
    /// An account's own row (several accounts), by its id.
    Account(String),
    Mailbox(View),
    Settings,
}

/// What the sidebar draws, as `Nimbra::sidebar` draws it.
pub struct Sidebar<'a> {
    /// The accounts' ids, in the sidebar's order.
    pub accounts: Vec<String>,
    /// The account shown.
    pub shown: &'a str,
    pub mailbox: View,
    pub demo: bool,
    /// Under All inboxes (several accounts): the mailboxes are every account's
    /// (`View::every`), and the labels are every account's by name.
    pub every: bool,
    /// The account has its own servers (IMAP): folders, and none of Gmail's categories or
    /// Important. Under All inboxes: every account has.
    pub folders: bool,
    pub labels: usize,
    /// The labels' ids, by index (`View::Label(i)` is `label_ids[i]`), for their order.
    /// Under All inboxes, their names in lower case.
    pub label_ids: Vec<String>,
    /// The folded sections ("accounts", "split", "mailbox", "labels").
    pub collapsed: &'a [String],
    /// The order dragged into each section, by section key ("split", "mailbox", and
    /// "labels:<account>"): mailbox names (`view_name`) or label ids.
    pub order: &'a std::collections::HashMap<String, Vec<String>>,
    /// Mailboxes hidden from the sidebar, by name.
    pub hidden: &'a [String],
    /// Sections showing their hidden mailboxes for now ("split", "mailbox").
    pub revealing: &'a [&'static str],
    /// Something is scheduled to send (for the account shown, or under All inboxes for
    /// any): Scheduled is listed, under Snoozed.
    pub scheduled: bool,
}

/// A mailbox's name in the settings (its place in the sidebar, or that it is hidden).
/// Labels go by their ids instead.
pub fn view_name(view: View) -> Option<&'static str> {
    Some(match view {
        View::Inbox => "inbox",
        View::Primary => "primary",
        View::Updates => "updates",
        View::Promotions => "promotions",
        View::Social => "social",
        View::Starred => "starred",
        View::Important => "important",
        View::Snoozed => "snoozed",
        View::Reminders => "reminders",
        View::Scheduled => "scheduled",
        View::Drafts => "drafts",
        View::Sent => "sent",
        View::Done => "done",
        View::AllMail => "all-mail",
        View::Spam => "spam",
        View::Trash => "trash",
        View::Every(_) | View::Search | View::Label(_) => return None,
    })
}

/// `defaults` in the order dragged (`order`, by name); any not named keep their default
/// order after those that are.
pub fn arrange(
    defaults: &[View],
    order: &[String],
    name: impl Fn(View) -> Option<String>,
) -> Vec<View> {
    let mut placed: Vec<View> = order
        .iter()
        .filter_map(|wanted| {
            defaults
                .iter()
                .copied()
                .find(|view| name(*view).as_deref() == Some(wanted.as_str()))
        })
        .collect();
    placed.dedup();
    for view in defaults {
        if !placed.contains(view) {
            placed.push(*view);
        }
    }
    placed
}

/// The most labels the sidebar lists.
pub use nimbra_core::listing::LABELS_SHOWN;

impl Sidebar<'_> {
    pub fn several(&self) -> bool {
        !self.demo && self.accounts.len() >= 2
    }

    /// The section's mailboxes in their default order. Under All inboxes, every account's,
    /// without the inbox and the Split Inbox: All inboxes is every account's inbox.
    fn defaults(&self, section: &str) -> Vec<View> {
        let views = self.own_defaults(section);
        if !self.every {
            return views;
        }
        if section == "split" {
            return Vec::new();
        }
        views
            .into_iter()
            .filter(|view| *view != View::Inbox)
            .map(View::every)
            .collect()
    }

    fn own_defaults(&self, section: &str) -> Vec<View> {
        let mut views = self.listed_defaults(section);
        if section == "mailbox" && self.scheduled {
            let at = views
                .iter()
                .position(|view| *view == View::Snoozed)
                .map_or(views.len(), |at| at + 1);
            views.insert(at, View::Scheduled);
        }
        views
    }

    fn listed_defaults(&self, section: &str) -> Vec<View> {
        match section {
            "split" if self.demo => vec![View::Inbox],
            "split" => nimbra_core::listing::split_mailboxes(self.folders),
            "mailbox" if self.demo => vec![
                View::Starred,
                View::Snoozed,
                View::Reminders,
                View::Drafts,
                View::Sent,
                View::Done,
            ],
            "mailbox" => nimbra_core::listing::mailboxes(self.folders),
            // Every account's labels by name (folders too) are listed under All inboxes.
            "labels" if self.demo || (self.folders && !self.every) => Vec::new(),
            "labels" => (0..self.labels.min(LABELS_SHOWN))
                .map(View::Label)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The key the section's order is kept under: labels are each account's own.
    pub fn order_key(&self, section: &str) -> String {
        if section == "labels" && self.every {
            "labels:every".to_string()
        } else if section == "labels" {
            format!("labels:{}", self.shown)
        } else {
            section.to_string()
        }
    }

    fn name(&self, view: View) -> Option<String> {
        match view.base() {
            View::Label(index) => self.label_ids.get(index).cloned(),
            view => view_name(view).map(str::to_string),
        }
    }

    /// The section's mailboxes as the sidebar shows them: in the order dragged, without
    /// those hidden (unless the section is showing them). The open mailbox and the inbox
    /// are never hidden.
    pub fn section(&self, section: &'static str) -> Vec<View> {
        let order = self
            .order
            .get(&self.order_key(section))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut arranged = arrange(&self.defaults(section), order, |view| self.name(view));
        // Not in an order dragged while it was not listed: under Snoozed, where it comes.
        if !order.iter().any(|name| name == "scheduled")
            && let Some(at) = arranged.iter().position(|v| v.base() == View::Scheduled)
        {
            let scheduled = arranged.remove(at);
            let under = arranged
                .iter()
                .position(|v| v.base() == View::Snoozed)
                .map_or(arranged.len().min(at), |at| at + 1);
            arranged.insert(under, scheduled);
        }
        arranged
            .into_iter()
            .filter(|view| {
                self.revealing.contains(&section) || !self.is_hidden(*view) || *view == self.mailbox
            })
            .collect()
    }

    /// Whether the mailbox is hidden (the inbox never is).
    pub fn is_hidden(&self, view: View) -> bool {
        let view = view.base();
        view != View::Inbox
            && view_name(view).is_some_and(|name| self.hidden.iter().any(|h| h == name))
    }

    /// How many of the section's mailboxes are hidden.
    pub fn hidden_in(&self, section: &str) -> usize {
        self.defaults(section)
            .into_iter()
            .filter(|view| self.is_hidden(*view))
            .count()
    }

    /// Top to bottom. A folded section still has the open mailbox, as on screen; the demo's
    /// sample rows, which do nothing, are left out.
    pub fn rows(&self) -> Vec<Row> {
        let open = |key: &str| !self.collapsed.iter().any(|k| k == key);
        let mut rows = vec![Row::Search];
        if self.several() {
            rows.push(Row::AllInboxes);
            for id in &self.accounts {
                if open("accounts") || (id == self.shown && !self.mailbox.is_every()) {
                    rows.push(Row::Account(id.clone()));
                }
            }
        }
        for key in ["split", "mailbox", "labels"] {
            for view in self.section(key) {
                if open(key) || view == self.mailbox {
                    rows.push(Row::Mailbox(view));
                }
            }
        }
        rows.push(Row::Settings);
        rows
    }

    /// The row of what is open, where the cursor starts.
    pub fn here(&self) -> Row {
        match self.mailbox {
            view if view.base() == View::Search => Row::Search,
            View::ALL_INBOXES if !self.several() => Row::Mailbox(View::Inbox),
            View::ALL_INBOXES => Row::AllInboxes,
            view => Row::Mailbox(view),
        }
    }

    /// Where ⌘1 to ⌘9 go: All inboxes and then each account, or with one account its Inbox.
    pub fn numbered(&self) -> Vec<Row> {
        if self.several() {
            std::iter::once(Row::AllInboxes)
                .chain(self.accounts.iter().cloned().map(Row::Account))
                .collect()
        } else {
            vec![Row::Mailbox(View::Inbox)]
        }
    }
}

/// Moves `at` by `delta` within `len` rows, stopping at either end.
pub fn step(at: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (at.min(len - 1) as isize + delta).clamp(0, len as isize - 1) as usize
}

/// Shift with an arrow: the picked rows run from the open one to `end`, which moves by
/// `delta`. Positions are in the list as shown. Returns the new end and what is picked.
pub fn extend(open: usize, end: usize, delta: isize, len: usize) -> (usize, Vec<usize>) {
    let end = step(end, delta, len);
    let open = open.min(len.saturating_sub(1));
    (end, (open.min(end)..=open.max(end)).collect())
}

/// A piece of a shortcut on the sheet: a key cap, a word between caps ("/", "then"), or
/// the keys of an action that can be changed (`shortcuts::TABLE`), as they are now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cap {
    Key(&'static str),
    Word(&'static str),
    /// The action's keys, by its id.
    Action(&'static str),
    /// The Go to shortcuts (G, then a letter), together.
    GoTo,
}

const fn k(key: &'static str) -> Cap {
    Cap::Key(key)
}

const fn w(word: &'static str) -> Cap {
    Cap::Word(word)
}

const fn a(id: &'static str) -> Cap {
    Cap::Action(id)
}

/// One row of the shortcuts sheet: the keys, and what they do.
pub type Shortcut = (&'static [Cap], &'static str);

/// What the sheet draws of a row's caps.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Key(String),
    Word(String),
}

/// The Go to actions, in the sheet's order.
const GO_TO: [&str; 7] = [
    "go-inbox",
    "go-starred",
    "go-snoozed",
    "go-scheduled",
    "go-sent",
    "go-drafts",
    "go-all-mail",
];

/// A row's caps as drawn, with the keys in effect now.
pub fn pieces(caps: &[Cap]) -> Vec<Piece> {
    pieces_with(caps, crate::shortcuts::keys)
}

/// A row's caps as drawn, with `keys` giving each action's keys.
pub fn pieces_with(caps: &[Cap], keys: impl Fn(&str) -> Vec<String>) -> Vec<Piece> {
    use crate::shortcuts::{compact, glyph};
    let mut out = Vec::new();
    for cap in caps {
        match cap {
            Cap::Key(key) => out.push(Piece::Key(key.to_string())),
            Cap::Word(word) => out.push(Piece::Word(word.to_string())),
            Cap::Action(id) => {
                let shown = compact(&keys(id));
                if shown.is_empty() {
                    out.push(Piece::Word("no key".into()));
                }
                out.extend(shown.into_iter().map(Piece::Key));
            }
            Cap::GoTo => {
                let firsts: Vec<String> = GO_TO
                    .iter()
                    .filter_map(|id| keys(id).into_iter().next())
                    .collect();
                let steps: Vec<Vec<&str>> = firsts
                    .iter()
                    .map(|key| key.split_whitespace().collect())
                    .collect();
                // G, then I S B L T D A: every one is G and a letter.
                let shared = steps
                    .first()
                    .filter(|first| first.len() == 2)
                    .map(|first| first[0])
                    .filter(|lead| steps.iter().all(|s| s.len() == 2 && s[0] == *lead));
                match shared {
                    Some(lead) if firsts.len() == GO_TO.len() => {
                        out.push(Piece::Key(glyph(lead)));
                        out.push(Piece::Word("then".into()));
                        out.extend(steps.iter().map(|s| Piece::Key(glyph(s[1]))));
                    }
                    _ if firsts.is_empty() => out.push(Piece::Word("no key".into())),
                    _ => out.extend(firsts.iter().map(|key| Piece::Key(glyph(key)))),
                }
            }
        }
    }
    out
}

/// Triage's last row: the thread's menu, which is the mouse's, not a key.
const RIGHT_CLICK: Cap = w("Right-click");

/// The shortcuts sheet (?), one tab each.
pub const SHORTCUT_TABS: &[(&str, &[Shortcut])] = &[
    (
        "Move",
        &[
            (&[a("next"), w("/"), a("prev")], "Next / previous thread"),
            (&[a("focus-sidebar")], "Move to the sidebar"),
            (&[a("first"), w("/"), a("last")], "First / last thread"),
            (&[a("pick-thread")], "Pick the open thread"),
            (&[a("pick-up"), w("/"), a("pick-down")], "Pick more threads"),
            (&[a("open-in-window")], "Open in its own window"),
            (&[a("page-down"), w("/"), a("page-up")], "Page down / up"),
            (&[Cap::GoTo], "Go to a mailbox"),
            (&[k("⌘1"), w("…"), k("⌘9")], "Switch account"),
            (&[a("back"), w("/"), a("forward")], "Back / forward"),
        ],
    ),
    (
        "Triage",
        &[
            (&[a("mark-done")], "Mark done"),
            (&[a("snooze")], "Snooze"),
            (&[a("toggle-star")], "Star or unstar"),
            (&[a("mark-unread")], "Mark unread or read"),
            (&[a("trash")], "Move to trash"),
            (&[a("undo")], "Undo"),
            (&[a("select-all")], "Select all"),
            (&[a("focus-search")], "Search"),
            (&[a("toggle-original")], "Original formatting or reader"),
            (&[RIGHT_CLICK], "More actions"),
        ],
    ),
    (
        "Write",
        &[
            (&[a("compose")], "New message"),
            (&[a("reply"), w("/"), a("reply-all")], "Reply / reply all"),
            (&[a("forward-message")], "Forward"),
            (&[a("undo")], "Undo send"),
            (&[a("send-scheduled-now")], "Send a scheduled message now"),
        ],
    ),
    (
        "Compose",
        &[
            (&[a("send")], "Send"),
            (&[a("send-later")], "Send later"),
            (&[a("save-draft")], "Save draft"),
            (&[a("attach-files")], "Attach files"),
            (&[k("⇥"), w("/"), k("⇧⇥")], "Next / previous field"),
            (&[a("full-compose")], "Full-page composer"),
            (
                &[a("bold"), a("italic"), a("underline")],
                "Bold, italic, underline",
            ),
            (&[a("link")], "Add a link"),
            (&[a("paste-plain")], "Paste without formatting"),
        ],
    ),
    (
        "Window",
        &[
            (&[a("toggle-sidebar")], "Show or hide the sidebar"),
            (&[a("toggle-list")], "Show or hide the message list"),
            (&[a("reload")], "Check for mail"),
            (&[a("toggle-theme")], "Light or dark"),
            (
                &[a("print"), w("/"), a("print-message")],
                "Print the conversation / message",
            ),
            (
                &[k("⌘="), w("/"), k("⌘-"), w("/"), k("⌘0")],
                "Zoom in / out / actual size",
            ),
            (
                &[a("full-view"), w("/"), k("esc")],
                "Read in full view / back to the list",
            ),
            (
                &[a("settings"), w("/"), a("shortcuts")],
                "Settings / these shortcuts",
            ),
            (
                &[a("close-window"), w("/"), k("⌘Q")],
                "Close the window / quit",
            ),
            (
                &[a("minimise"), w("/"), a("hide-app")],
                "Minimise / hide Nimbra",
            ),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: usize) -> Vec<String> {
        (0..n)
            .map(|i| {
                if i == 0 {
                    String::new()
                } else {
                    format!("a{i}")
                }
            })
            .collect()
    }

    fn sidebar<'a>(accounts: &[String], collapsed: &'a [String], mailbox: View) -> Sidebar<'a> {
        Sidebar {
            accounts: accounts.to_vec(),
            shown: "",
            mailbox,
            demo: false,
            every: accounts.len() >= 2 && mailbox.is_every(),
            folders: false,
            labels: 3,
            label_ids: vec!["L0".into(), "L1".into(), "L2".into()],
            collapsed,
            order: &NO_ORDER,
            hidden: &[],
            revealing: &[],
            scheduled: false,
        }
    }

    #[test]
    fn all_inboxes_lists_every_accounts_mailboxes() {
        let several = ids(2);
        let all = sidebar(&several, &[], View::ALL_INBOXES);
        let rows = all.rows();
        // The inbox is All inboxes itself; the rest are every account's.
        assert!(!rows.contains(&Row::Mailbox(View::Inbox)));
        assert!(!rows.contains(&Row::Mailbox(View::every(View::Inbox))));
        for view in [View::Trash, View::Sent, View::Important, View::Label(0)] {
            assert!(rows.contains(&Row::Mailbox(View::every(view))), "{view:?}");
            assert!(!rows.contains(&Row::Mailbox(view)), "{view:?}");
        }
        // No Split Inbox: All inboxes is every account's inbox.
        for view in [View::Primary, View::Updates, View::Promotions, View::Social] {
            assert!(!rows.contains(&Row::Mailbox(View::every(view))), "{view:?}");
            assert!(!rows.contains(&Row::Mailbox(view)), "{view:?}");
        }
        assert_eq!(all.here(), Row::AllInboxes);
        // Every account's Trash open: still every account's mailboxes, Trash the one here.
        let trash = sidebar(&several, &[], View::every(View::Trash));
        assert_eq!(trash.here(), Row::Mailbox(View::every(View::Trash)));
        assert!(
            trash
                .rows()
                .contains(&Row::Mailbox(View::every(View::Sent)))
        );
        // One account's own mailbox: its own again.
        let own = sidebar(&several, &[], View::Trash).rows();
        assert!(own.contains(&Row::Mailbox(View::Inbox)));
        assert!(own.contains(&Row::Mailbox(View::Sent)));
        // Hiding a mailbox hides every account's too.
        let hidden = ["sent".to_string()];
        let bar = Sidebar {
            hidden: &hidden,
            ..sidebar(&several, &[], View::ALL_INBOXES)
        };
        assert!(!bar.rows().contains(&Row::Mailbox(View::every(View::Sent))));
    }

    static NO_ORDER: std::sync::LazyLock<std::collections::HashMap<String, Vec<String>>> =
        std::sync::LazyLock::new(Default::default);

    #[test]
    fn mailboxes_follow_the_order_dragged_and_leave_out_the_hidden() {
        let accounts = ids(1);
        let mut order = std::collections::HashMap::new();
        order.insert("mailbox".to_string(), vec!["sent".into(), "starred".into()]);
        order.insert("labels:".to_string(), vec!["L2".into()]);
        let hidden = ["spam".to_string(), "inbox".to_string()];
        let bar = Sidebar {
            order: &order,
            hidden: &hidden,
            ..sidebar(&accounts, &[], View::Inbox)
        };
        let mailbox = bar.section("mailbox");
        assert_eq!(mailbox[..3], [View::Sent, View::Starred, View::Important]);
        assert!(!mailbox.contains(&View::Spam));
        assert_eq!(bar.hidden_in("mailbox"), 1);
        // The inbox is never hidden; labels have their own order.
        assert_eq!(bar.section("split")[0], View::Inbox);
        assert_eq!(
            bar.section("labels"),
            [View::Label(2), View::Label(0), View::Label(1)]
        );
        // Showing the hidden ones, or having one open, brings it back.
        let revealing = Sidebar {
            revealing: &["mailbox"],
            ..bar
        };
        assert!(revealing.section("mailbox").contains(&View::Spam));
        let open = Sidebar {
            mailbox: View::Spam,
            order: &order,
            hidden: &hidden,
            ..sidebar(&accounts, &[], View::Spam)
        };
        assert!(open.section("mailbox").contains(&View::Spam));
    }

    #[test]
    fn one_account_walks_search_mailboxes_labels_and_settings() {
        let accounts = ids(1);
        let rows = sidebar(&accounts, &[], View::Inbox).rows();
        assert_eq!(rows.first(), Some(&Row::Search));
        assert_eq!(rows[1], Row::Mailbox(View::Inbox));
        assert!(!rows.contains(&Row::AllInboxes));
        assert_eq!(rows[rows.len() - 2], Row::Mailbox(View::Label(2)));
        assert_eq!(rows.last(), Some(&Row::Settings));
        assert_eq!(rows.len(), 1 + 5 + 10 + 3 + 1);
    }

    #[test]
    fn several_accounts_come_first_after_search() {
        let accounts = ids(3);
        let rows = sidebar(&accounts, &[], View::Inbox).rows();
        assert_eq!(
            rows[1..5],
            [
                Row::AllInboxes,
                Row::Account(String::new()),
                Row::Account("a1".into()),
                Row::Account("a2".into()),
            ]
        );
    }

    #[test]
    fn a_folded_section_keeps_only_what_is_open() {
        let accounts = ids(3);
        let collapsed = [
            "mailbox".to_string(),
            "accounts".to_string(),
            "labels".into(),
        ];
        let rows = sidebar(&accounts, &collapsed, View::Sent).rows();
        assert!(rows.contains(&Row::Mailbox(View::Sent)));
        assert!(!rows.contains(&Row::Mailbox(View::Starred)));
        assert!(
            !rows
                .iter()
                .any(|r| matches!(r, Row::Mailbox(View::Label(_))))
        );
        // The account shown stays, as on screen; the others fold away.
        assert!(rows.contains(&Row::Account(String::new())));
        assert!(!rows.contains(&Row::Account("a1".into())));
        // In All inboxes no account is shown, so none stays.
        let all = sidebar(&accounts, &collapsed, View::ALL_INBOXES).rows();
        assert!(!all.iter().any(|r| matches!(r, Row::Account(_))));
    }

    #[test]
    fn labels_stop_where_the_sidebar_does() {
        let accounts = ids(1);
        let mut many = sidebar(&accounts, &[], View::Inbox);
        many.labels = 90;
        let labels = many
            .rows()
            .iter()
            .filter(|r| matches!(r, Row::Mailbox(View::Label(_))))
            .count();
        assert_eq!(labels, LABELS_SHOWN);
    }

    #[test]
    fn the_demo_has_only_rows_that_open_something() {
        let accounts = ids(3);
        let mut demo = sidebar(&accounts, &[], View::Inbox);
        demo.demo = true;
        let rows = demo.rows();
        assert!(!rows.contains(&Row::AllInboxes));
        assert!(!rows.contains(&Row::Mailbox(View::Primary)));
        assert!(!rows.contains(&Row::Mailbox(View::AllMail)));
        assert!(rows.contains(&Row::Mailbox(View::Done)));
    }

    #[test]
    fn the_cursor_starts_on_what_is_open() {
        let one = ids(1);
        let several = ids(2);
        assert_eq!(
            sidebar(&one, &[], View::Drafts).here(),
            Row::Mailbox(View::Drafts)
        );
        assert_eq!(
            sidebar(&several, &[], View::ALL_INBOXES).here(),
            Row::AllInboxes
        );
        assert_eq!(sidebar(&one, &[], View::Search).here(), Row::Search);
        for (accounts, mailbox) in [(&one, View::Starred), (&several, View::ALL_INBOXES)] {
            let s = sidebar(accounts, &[], mailbox);
            assert!(s.rows().contains(&s.here()));
        }
    }

    #[test]
    fn numbers_go_to_all_inboxes_then_each_account() {
        let several = ids(2);
        assert_eq!(
            sidebar(&several, &[], View::Inbox).numbered(),
            [
                Row::AllInboxes,
                Row::Account(String::new()),
                Row::Account("a1".into())
            ]
        );
        let one = ids(1);
        assert_eq!(
            sidebar(&one, &[], View::Inbox).numbered(),
            [Row::Mailbox(View::Inbox)]
        );
    }

    #[test]
    fn every_tab_has_rows_and_each_row_a_key() {
        let names: Vec<&str> = SHORTCUT_TABS.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["Move", "Triage", "Write", "Compose", "Window"]);
        for (name, rows) in SHORTCUT_TABS {
            assert!(!rows.is_empty(), "{name}");
            // The window is as tall as the tallest tab: ten rows at most.
            assert!(rows.len() <= 10, "{name}");
            for (caps, action) in *rows {
                assert!(
                    pieces(caps).iter().any(|p| matches!(p, Piece::Key(_)))
                        || *caps == [RIGHT_CLICK],
                    "{action}"
                );
                for cap in *caps {
                    if let Cap::Action(id) = cap {
                        assert!(crate::shortcuts::find(id).is_some(), "{id}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_sheet_shows_the_keys_in_effect() {
        let defaults = |id: &str| {
            crate::shortcuts::keys_in(&Default::default(), crate::shortcuts::find(id).unwrap())
        };
        let key = |k: &str| Piece::Key(k.into());
        let word = |w: &str| Piece::Word(w.into());
        let snooze_chord = if cfg!(windows) { "Ctrl+K" } else { "⌘K" };
        assert_eq!(
            pieces_with(&[a("snooze")], defaults),
            [key("H"), key(snooze_chord)]
        );
        assert_eq!(
            pieces_with(&[Cap::GoTo], defaults),
            [
                key("G"),
                word("then"),
                key("I"),
                key("S"),
                key("B"),
                key("L"),
                key("T"),
                key("D"),
                key("A")
            ]
        );
        // Changed: Inbox on F1, and Undo with no key at all.
        let changed = |id: &str| match id {
            "go-inbox" => vec!["f1".to_string()],
            "undo" => Vec::new(),
            id => defaults(id),
        };
        assert_eq!(
            pieces_with(&[Cap::GoTo], changed)[..2],
            [key("F1"), key("G S")]
        );
        assert_eq!(pieces_with(&[a("undo")], changed), [word("no key")]);
    }

    #[test]
    fn steps_stop_at_the_ends() {
        assert_eq!(step(0, -1, 5), 0);
        assert_eq!(step(4, 1, 5), 4);
        assert_eq!(step(2, 1, 5), 3);
        // A cursor left past the end (rows went away) comes back in.
        assert_eq!(step(9, 0, 5), 4);
        assert_eq!(step(3, 1, 0), 0);
    }

    #[test]
    fn shift_picks_from_the_open_row_to_the_moving_end() {
        assert_eq!(extend(2, 2, 1, 6), (3, vec![2, 3]));
        assert_eq!(extend(2, 3, 1, 6), (4, vec![2, 3, 4]));
        // Back past the open row, it picks upwards instead.
        assert_eq!(extend(2, 2, -1, 6), (1, vec![1, 2]));
        assert_eq!(extend(2, 3, -1, 6), (2, vec![2]));
        assert_eq!(extend(5, 5, 1, 6), (5, vec![5]));
    }

    #[test]
    fn scheduled_is_listed_under_snoozed_only_while_something_waits() {
        let one = ids(1);
        let bar = sidebar(&one, &[], View::Inbox);
        assert!(!bar.section("mailbox").contains(&View::Scheduled));
        let waiting = Sidebar {
            scheduled: true,
            ..sidebar(&one, &[], View::Inbox)
        };
        let views = waiting.section("mailbox");
        let snoozed = views.iter().position(|v| *v == View::Snoozed).unwrap();
        assert_eq!(views[snoozed + 1], View::Scheduled);
        assert!(waiting.rows().contains(&Row::Mailbox(View::Scheduled)));
        // Every account's, under All inboxes.
        let two = ids(2);
        let every = Sidebar {
            scheduled: true,
            ..sidebar(&two, &[], View::ALL_INBOXES)
        };
        assert!(
            every
                .section("mailbox")
                .contains(&View::every(View::Scheduled))
        );
    }

    #[test]
    fn scheduled_comes_under_snoozed_in_an_order_dragged_without_it() {
        let one = ids(1);
        let mut order = std::collections::HashMap::new();
        order.insert(
            "mailbox".to_string(),
            vec![
                "sent".to_string(),
                "snoozed".to_string(),
                "starred".to_string(),
            ],
        );
        let bar = Sidebar {
            scheduled: true,
            order: &order,
            ..sidebar(&one, &[], View::Inbox)
        };
        let views = bar.section("mailbox");
        assert_eq!(
            &views[..4],
            [View::Sent, View::Snoozed, View::Scheduled, View::Starred]
        );
        // Dragged somewhere itself, it stays there.
        order.insert(
            "mailbox".to_string(),
            vec!["scheduled".to_string(), "sent".to_string()],
        );
        let bar = Sidebar {
            scheduled: true,
            order: &order,
            ..sidebar(&one, &[], View::Inbox)
        };
        assert_eq!(bar.section("mailbox")[0], View::Scheduled);
    }
}
