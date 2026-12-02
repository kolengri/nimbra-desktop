//! Emails in their own formatting inside a conversation: a web view for each open message
//! that has HTML, as tall as the email, placed where that message's body is in the
//! reader's column and clipped to it (`HtmlView::place`), so the conversation scrolls as
//! one, with every message's header and actions native around the emails.
//!
//! Heights come from the page (`HtmlView::measure`) once it has loaded, and again when its
//! width or zoom changes; they arrive as `Event`s the window's owner hands to `handle`.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::webview::HtmlView;

/// How the emails are shown: a change loads them again.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    /// Remote images allowed.
    pub images: bool,
    pub dark: bool,
    /// Light emails given a dark page (`dark_mail.js`).
    pub darkened: bool,
}

/// Something of the app's own drawn over the emails, which are native views above all the
/// app draws.
#[derive(Clone, Copy, PartialEq)]
pub enum Cover {
    /// A rounded hole (window points) where it sits on top of an email, such as a floating
    /// reply: the email shows around it.
    Hole((f32, f32, f32, f32)),
    /// It floats in from the window's left edge as far as this (window points), as the
    /// hidden sidebar does: the emails are clipped short of it.
    Left(f32),
}

/// A message to show: its key (`message_key`) and its HTML. A message's HTML never
/// changes under its key, so it is only read when the view is made or its look changes.
pub struct Wanted<'a> {
    pub key: String,
    pub html: &'a str,
    /// Shown, as its message is open. A folded one is loaded and laid out hidden, at the
    /// column's width, so its message opens straight to its height.
    pub open: bool,
    /// The thread's latest message: there at once at its height, with no opening.
    pub latest: bool,
    /// The account it is in, for the `mailto:` links in it (`None`: the window's).
    pub account: Option<&'a str>,
}

pub enum Event {
    /// The page of that view has loaded.
    Loaded(u64),
    /// How tall that view's email is, in points.
    Height(u64, f32),
    /// A picture of that view's email (TIFF), at the width and height it was taken at.
    Snapshot(u64, Option<Vec<u8>>, f32, f32),
    /// The process drawing that view's page has gone: it is blank until made again.
    Ended(u64),
    /// The reader asked for that view's email again (`Slot::retry`).
    Retry(u64),
}

/// A picture of an email as drawn, and the size it was drawn at (`Slot::snapshot`).
struct Snapshot {
    image: std::sync::Arc<gpui::Image>,
    width: f32,
    height: f32,
}

/// One message's web view, as the column places it while it is drawn.
pub struct Slot {
    id: u64,
    pub view: Rc<HtmlView>,
    /// The email's height in points; 0 until it has been measured.
    height: Rc<Cell<f32>>,
    /// When it first got its height, and from what: it opens to it (`shown_height`).
    opening: Cell<Option<(std::time::Instant, f32)>>,
    width: Cell<f32>,
    /// Whether it has been placed in a column (`HtmlView::place`) at least once.
    placed: Cell<bool>,
    /// The latest message's: it does not open to its height, it is there.
    latest: Cell<bool>,
    /// When it was made, for how long it may keep the reader waiting (`waiting`).
    made: std::time::Instant,
    /// When its height was last asked for while it has none (`measure_waiting`).
    asked: Cell<Option<std::time::Instant>>,
    /// The zoom its height was measured at.
    zoom: Cell<f32>,
    /// Shown as its message is open (`Wanted::open`).
    open: Cell<bool>,
    /// Its page has loaded, images and all.
    loaded: Cell<bool>,
    /// When its height last changed: a picture is taken once it holds still.
    steady_since: Cell<std::time::Instant>,
    /// A picture of it is on its way.
    snapping: Cell<bool>,
    /// The picture the app draws in its place while things move (`take_snapshots`).
    snapshot: std::cell::RefCell<Option<Snapshot>>,
    /// The column's width as last placed, shared by the window's views.
    column: Rc<Cell<f32>>,
    page: Cell<Option<Look>>,
    /// Its page's process went too often (`RESTARTS`): it is not made again by itself.
    gave_up: Cell<bool>,
    tell: UnboundedSender<Event>,
}

/// How long an email may take to get its height before the reader stops waiting for it
/// and offers to try again (`Slot::failed`).
const LONGEST: std::time::Duration = std::time::Duration::from_secs(10);

/// How many times in a row an email's view is made again by itself after its page's
/// process went, before it is left for the reader to try again: a mail that brings the
/// process down each time does not do so forever.
const RESTARTS: u32 = 2;

/// How long a view lives before its page's process going is no longer counted against
/// its mail (`RESTARTS`).
const STEADY_LIFE: std::time::Duration = std::time::Duration::from_secs(60);

/// How long an email takes to open to its height.
const OPENING: std::time::Duration = std::time::Duration::from_millis(200);

impl Slot {
    /// Tells it from the window's other views (for element ids).
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The email's height in points; 0 until it has been measured.
    pub fn height(&self) -> f32 {
        self.height.get()
    }

    /// The picture of the email as it is drawn now (its size unchanged since), if any.
    pub fn snapshot(&self) -> Option<std::sync::Arc<gpui::Image>> {
        let snapshot = self.snapshot.borrow();
        let snapshot = snapshot.as_ref()?;
        ((snapshot.width - self.width.get()).abs() <= 0.5
            && (snapshot.height - self.height.get()).abs() <= 0.5)
            .then(|| snapshot.image.clone())
    }

    /// Its page is still loading or being measured, for a while at most: one that never
    /// answers does not keep the reader waiting.
    pub fn waiting(&self) -> bool {
        !self.gave_up.get() && self.height.get() <= 0. && self.made.elapsed() < LONGEST
    }

    /// Its email could not be shown: its page never answered in time, or its process
    /// kept going. The reader offers to try again (`retry`).
    pub fn failed(&self) -> bool {
        self.gave_up.get() || (self.height.get() <= 0. && self.made.elapsed() >= LONGEST)
    }

    /// Makes its view again, from nothing, at the owner's next frame.
    pub fn retry(&self) {
        let _ = self.tell.unbounded_send(Event::Retry(self.id));
    }

    /// How much of the email shows now, and whether that is still growing: a message opens
    /// to its email's height (ease-out), rather than the email appearing all at once and
    /// pushing what is under it down. Later changes of height (a wider window) are at once.
    pub fn shown_height(&self) -> (f32, bool) {
        let height = self.height.get();
        let Some((start, from)) = self.opening.get() else {
            return (height, false);
        };
        let t = start.elapsed().as_secs_f32() / OPENING.as_secs_f32();
        if t >= 1. {
            self.opening.set(None);
            return (height, false);
        }
        let eased = 1. - (1. - t).powi(3);
        (from + (height - from) * eased, true)
    }

    /// Puts the email at `full` (window points), shown inside `clip`. A new width asks for
    /// its height again.
    pub fn place(&self, full: (f32, f32, f32, f32), clip: (f32, f32, f32, f32)) {
        self.view.place(full, clip);
        self.placed.set(true);
        self.column.set(full.2);
        if (self.width.replace(full.2) - full.2).abs() > 0.5 {
            self.measure();
        }
    }

    /// Its height asked for early, before its page has finished loading (its images): the
    /// text is laid out long before, so it shows then, and grows when the images come.
    /// Too small an answer is the page not there yet, and is not taken.
    fn measure_early(&self) {
        const SOME_TEXT: f32 = 40.;
        let (id, tell) = (self.id, self.tell.clone());
        self.view.measure(move |height| {
            if height >= SOME_TEXT {
                let _ = tell.unbounded_send(Event::Height(id, height));
            }
        });
    }

    fn measure(&self) {
        let (id, tell) = (self.id, self.tell.clone());
        self.view.measure(move |height| {
            let _ = tell.unbounded_send(Event::Height(id, height));
        });
    }
}

/// How many emails no longer wanted stay loaded, hidden, so that going back to them is
/// instant: the most recently left first.
const KEEP_LEFT: usize = 10;

/// The web views of the conversation a window shows.
pub struct MailViews {
    building: HashMap<String, (u64, crate::native_child::Child<Rc<HtmlView>>)>,
    slots: HashMap<String, Rc<Slot>>,
    /// The slots not wanted now, kept for a return (`KEEP_LEFT`), most recently left first.
    left: std::collections::VecDeque<String>,
    next: u64,
    tell: UnboundedSender<Event>,
    zoom: f32,
    shown: bool,
    /// The column's width as last placed (`Slot::column`).
    column: Rc<Cell<f32>>,
    /// How many times in a row each email's view was made again after its page's
    /// process went (`RESTARTS`), by key.
    restarts: HashMap<String, u32>,
}

impl MailViews {
    /// The views, and where their events arrive (for the owner to `handle`).
    pub fn new() -> (Self, UnboundedReceiver<Event>) {
        let (tell, events) = unbounded();
        (
            MailViews {
                building: HashMap::new(),
                slots: HashMap::new(),
                left: std::collections::VecDeque::new(),
                next: 0,
                tell,
                zoom: 1.,
                shown: false,
                column: Rc::new(Cell::new(0.)),
                restarts: HashMap::new(),
            },
            events,
        )
    }

    /// Makes the views match `wanted`: new ones are made and loaded; the others are
    /// hidden, the last `KEEP_LEFT` of them kept loaded for a return. While `shown` is
    /// false they are all hidden but kept, so they need not load again. False when there
    /// is no web view on this system.
    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        wanted: Vec<Wanted<'_>>,
        look: Look,
        account: &str,
        zoom: f32,
        shown: bool,
        cover: Option<Cover>,
        window: &gpui::Window,
        cx: &gpui::App,
    ) -> bool {
        self.building
            .retain(|key, _| wanted.iter().any(|w| w.key == *key));
        // Left now: hidden, and kept among the last few left; older ones go.
        let mut gone: Vec<String> = self
            .slots
            .keys()
            .filter(|key| !wanted.iter().any(|w| w.key == **key) && !self.left.contains(key))
            .cloned()
            .collect();
        gone.sort();
        for key in gone {
            if let Some(slot) = self.slots.get(&key) {
                slot.view.set_visible(false);
                // Pictures are for the conversation on screen only (they are large).
                slot.snapshot.borrow_mut().take();
            }
            self.left.push_front(key);
        }
        self.left
            .retain(|key| !wanted.iter().any(|w| w.key == *key));
        while self.left.len() > KEEP_LEFT {
            if let Some(oldest) = self.left.pop_back() {
                self.slots.remove(&oldest);
            }
        }
        self.zoom = zoom;
        self.shown = shown;
        for Wanted {
            key,
            html,
            open,
            latest,
            account: own,
        } in wanted
        {
            let slot = match self.slots.get(&key) {
                Some(slot) => slot.clone(),
                None => {
                    let (id, request) = self.building.entry(key.clone()).or_insert_with(|| {
                        let id = self.next;
                        self.next += 1;
                        let loaded = self.tell.clone();
                        let ended = self.tell.clone();
                        let request = HtmlView::with_events(
                            window,
                            cx,
                            move || {
                                let _ = loaded.unbounded_send(Event::Loaded(id));
                            },
                            move || {
                                let _ = ended.unbounded_send(Event::Ended(id));
                            },
                        );
                        (id, request)
                    });
                    if request.pending() {
                        continue;
                    }
                    let Some(view) = request.get().cloned() else {
                        return false;
                    };
                    let id = *id;
                    self.building.remove(&key);
                    let slot = Rc::new(Slot {
                        id,
                        view,
                        height: Rc::new(Cell::new(0.)),
                        opening: Cell::new(None),
                        width: Cell::new(0.),
                        placed: Cell::new(false),
                        latest: Cell::new(latest),
                        made: std::time::Instant::now(),
                        asked: Cell::new(None),
                        zoom: Cell::new(zoom),
                        open: Cell::new(open),
                        loaded: Cell::new(false),
                        steady_since: Cell::new(std::time::Instant::now()),
                        snapping: Cell::new(false),
                        snapshot: std::cell::RefCell::new(None),
                        column: self.column.clone(),
                        page: Cell::new(None),
                        gave_up: Cell::new(false),
                        tell: self.tell.clone(),
                    });
                    self.slots.insert(key, slot.clone());
                    slot
                }
            };
            slot.open.set(open);
            // Left blank (`RESTARTS`): nothing is loaded or shown until it is tried again.
            if slot.gave_up.get() {
                slot.view.set_visible(false);
                continue;
            }
            if slot.page.get() != Some(look) {
                // Another page: its picture is of the old one.
                slot.loaded.set(false);
                slot.snapshot.borrow_mut().take();
                slot.view.set_dark(look.dark, look.darkened);
                slot.view
                    .show(html, look.images, Some(own.unwrap_or(account)));
                slot.page.set(Some(look));
            }
            slot.view.set_zoom(zoom);
            // Measured at another zoom (or kept while the zoom changed): measured again.
            if (slot.zoom.replace(zoom) - zoom).abs() > f32::EPSILON {
                slot.measure();
            }
            if open {
                let (hole, left) = match cover {
                    Some(Cover::Hole(hole)) => (Some(hole), 0.),
                    Some(Cover::Left(left)) => (None, left),
                    None => (None, 0.),
                };
                slot.view.set_hole(hole);
                slot.view.set_left(left);
                // One that never answered stays out of the way of the reader's offer to try
                // again; a late answer still gives it its height, and it shows then.
                slot.view.set_visible(shown && !slot.failed());
                continue;
            }
            slot.view.set_visible(false);
            // Laid out where it will show, so its height is known before it opens. (Once
            // placed, it keeps the frame its column gave it.)
            let column = self.column.get();
            if !slot.placed.get() && column > 0. && (slot.width.get() - column).abs() > 0.5 {
                slot.view.set_bounds(0., 0., column, 1.);
                slot.width.set(column);
                slot.measure();
            }
        }
        true
    }

    /// The key of the view `id`, while there is one.
    fn key_of(&self, id: u64) -> Option<String> {
        self.slots
            .iter()
            .find(|(_, slot)| slot.id == id)
            .map(|(key, _)| key.clone())
    }

    /// Drops a view, so the next `sync` that wants it makes a new one.
    fn forget(&mut self, key: &str) {
        if let Some(slot) = self.slots.remove(key) {
            slot.view.set_visible(false);
        }
        self.left.retain(|left| left != key);
    }

    /// The view of a message, while it is wanted.
    pub fn slot(&self, key: &str) -> Option<Rc<Slot>> {
        self.slots.get(key).cloned()
    }

    /// Takes an event in; true when a height changed, so the column is laid out again.
    pub fn handle(&mut self, event: Event) -> bool {
        match event {
            Event::Loaded(id) => {
                if let Some(slot) = self.slots.values().find(|s| s.id == id) {
                    slot.loaded.set(true);
                    slot.measure();
                }
                false
            }
            Event::Ended(id) => {
                let Some(key) = self.key_of(id) else {
                    return false;
                };
                // One that lived a while went with the others (sleep, memory pressure),
                // not because of its mail: the count starts again.
                if self
                    .slots
                    .get(&key)
                    .is_some_and(|s| s.made.elapsed() >= STEADY_LIFE)
                {
                    self.restarts.remove(&key);
                }
                let restarts = self.restarts.entry(key.clone()).or_default();
                *restarts += 1;
                if *restarts > RESTARTS {
                    if let Some(slot) = self.slots.get(&key) {
                        slot.gave_up.set(true);
                        slot.view.set_visible(false);
                    }
                } else {
                    // Made again, from nothing, at the next frame (`sync`).
                    self.forget(&key);
                }
                true
            }
            Event::Retry(id) => {
                let Some(key) = self.key_of(id) else {
                    return false;
                };
                self.restarts.remove(&key);
                self.forget(&key);
                true
            }
            Event::Snapshot(id, tiff, width, height) => {
                let Some(slot) = self.slots.values().find(|s| s.id == id) else {
                    return false;
                };
                slot.snapping.set(false);
                let Some(tiff) = tiff else {
                    return false;
                };
                *slot.snapshot.borrow_mut() = Some(Snapshot {
                    image: std::sync::Arc::new(gpui::Image::from_bytes(
                        gpui::ImageFormat::Tiff,
                        tiff,
                    )),
                    width,
                    height,
                });
                true
            }
            Event::Height(id, height) => {
                let Some(slot) = self.slots.values().find(|s| s.id == id) else {
                    return false;
                };
                let old = slot.height.replace(height);
                if (old - height).abs() > 0.5 {
                    slot.steady_since.set(std::time::Instant::now());
                }
                // Its first height: a message opened opens to it (unless motion is reduced);
                // the latest, which the conversation opens on, is there at once.
                if old <= 0.
                    && !slot.latest.get()
                    && !crate::integration::display_options().reduce_motion
                {
                    slot.opening.set(Some((std::time::Instant::now(), 0.)));
                }
                (old - height).abs() > 0.5
            }
        }
    }

    /// Asks the shown emails that have no height yet for one, every so often (each frame
    /// asks; this keeps it to `EVERY`), so they show as soon as their text is laid out.
    pub fn measure_waiting(&self) {
        const EVERY: std::time::Duration = std::time::Duration::from_millis(50);
        if !self.shown {
            return;
        }
        for slot in self.slots.values() {
            if slot.height.get() > 0.
                || !slot.placed.get()
                || slot.asked.get().is_some_and(|at| at.elapsed() < EVERY)
            {
                continue;
            }
            slot.asked.set(Some(std::time::Instant::now()));
            slot.measure_early();
        }
    }

    /// Takes a picture of each open email that has loaded and holds still, unless it has
    /// one of it as it is: the app draws it in the email's place while things move
    /// (`reading::email_frame`). Not while they move, nor of very tall emails (memory).
    pub fn take_snapshots(&self, moving: bool) {
        const STEADY: std::time::Duration = std::time::Duration::from_millis(250);
        const TALLEST: f32 = 4000.;
        if moving || !self.shown {
            return;
        }
        for slot in self.slots.values() {
            let height = slot.height.get();
            if !slot.open.get()
                || !slot.placed.get()
                || !slot.loaded.get()
                || slot.snapping.get()
                || height <= 0.
                || height > TALLEST
                || slot.steady_since.get().elapsed() < STEADY
                || slot.snapshot().is_some()
            {
                continue;
            }
            slot.snapping.set(true);
            let (id, tell, width) = (slot.id, slot.tell.clone(), slot.width.get());
            slot.view.snapshot(move |tiff| {
                let _ = tell.unbounded_send(Event::Snapshot(id, tiff, width, height));
            });
        }
    }

    pub fn hide(&mut self) {
        self.shown = false;
        for slot in self.slots.values() {
            slot.view.set_visible(false);
        }
    }

    pub fn clear(&mut self) {
        self.building.clear();
        self.slots.clear();
        self.left.clear();
        self.restarts.clear();
    }

    /// Takes the keyboard from the email that has it, for the app's own view.
    pub fn release_keyboard(&self) {
        for slot in self.slots.values().filter(|slot| slot.view.focused()) {
            slot.view.blur();
        }
    }

    /// ⌘C in the email the keyboard is in. False when it is in none.
    pub fn copy(&self) -> bool {
        self.slots
            .values()
            .find(|slot| slot.view.focused())
            .is_some_and(|slot| slot.view.copy())
    }
}

/// How many of a thread's folded messages (the latest of them) have their emails loaded
/// ahead, hidden, so they open at once to their height.
const AHEAD: usize = 12;

/// The messages of `mail` with HTML to have as emails: the open ones, shown, and the
/// latest folded ones, hidden (`all`: every message open, as a message window shows them;
/// `latest_open`: the latest message is not folded).
pub fn wanted<'a>(
    mail: &'a crate::data::Mail,
    thread: &str,
    all: bool,
    latest_open: bool,
) -> Vec<Wanted<'a>> {
    let latest = mail
        .html
        .as_deref()
        .map(|html| (0, mail.html_view_id(), html, all || latest_open));
    // Newest first, so the ones loaded ahead are the latest.
    let earlier = mail.earlier.iter().enumerate().filter_map(|(k, e)| {
        let open = all || e.expanded;
        let html = e.html.as_deref().filter(|_| open || k < AHEAD)?;
        Some((k + 1, e.header.message_id.as_str(), html, open))
    });
    latest
        .into_iter()
        .chain(earlier)
        .map(|(index, id, html, open)| Wanted {
            key: message_key(thread, id, index),
            html,
            open,
            // In a window of its own every message is open at once: none grows into place.
            latest: index == 0 || all,
            account: None,
        })
        .collect()
}

/// A message's key among the views: its thread's, and its own Message-ID, or else its
/// place in the thread (sample mail has no ids).
pub fn message_key(thread: &str, message_id: &str, index: usize) -> String {
    if message_id.is_empty() {
        format!("{thread}#{index}")
    } else {
        format!("{thread}<{message_id}>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_known_by_its_id_else_its_place() {
        assert_eq!(message_key("a:t1", "<m@x>", 2), "a:t1<<m@x>>");
        assert_eq!(message_key("a:t1", "", 2), "a:t1#2");
        assert_ne!(message_key("a:t1", "", 1), message_key("a:t2", "", 1));
    }

    #[test]
    fn a_refetched_scheduled_draft_gets_a_new_original_page() {
        let mut mail = crate::data::Mail {
            scheduled_page: Some("scheduled-1".into()),
            ..Default::default()
        };
        mail.html = Some("<p>First version</p>".into());
        let key = |m: &crate::data::Mail| wanted(m, "account:draft", false, true)[0].key.clone();
        let first = key(&mail);
        assert_eq!(key(&mail), first);
        mail.html = Some("<p>Second version</p>".into());
        mail.scheduled_page = Some("scheduled-2".into());
        assert_ne!(key(&mail), first);
        assert!(mail.header.message_id.is_empty());
    }

    #[test]
    fn the_open_messages_with_html_are_shown_as_emails() {
        let mut m = crate::data::inbox().remove(0);
        let keys = |m: &crate::data::Mail, all: bool| -> Vec<String> {
            wanted(m, "t", all, true)
                .into_iter()
                .map(|w| w.key)
                .collect()
        };
        let open = |m: &crate::data::Mail, all: bool| -> Vec<String> {
            wanted(m, "t", all, true)
                .into_iter()
                .filter(|w| w.open)
                .map(|w| w.key)
                .collect()
        };
        // The latest is always open; the earlier ones once opened, and loaded ahead till then.
        assert_eq!(keys(&m, false), ["t#0", "t#1", "t#2"]);
        assert_eq!(open(&m, false), ["t#0"]);
        m.earlier[1].expanded = true;
        assert_eq!(open(&m, false), ["t#0", "t#2"]);
        // A message window shows every message.
        assert_eq!(keys(&m, true), ["t#0", "t#1", "t#2"]);
        // One without HTML is drawn by the reader instead.
        m.earlier[0].html = None;
        assert_eq!(keys(&m, true), ["t#0", "t#2"]);
        assert!(wanted(&m, "t", false, true)[1].html.contains("first pass"));
    }

    #[test]
    fn a_folded_latest_message_keeps_its_email_loaded_but_hidden() {
        let m = crate::data::inbox().remove(0);
        let latest = |all: bool, open: bool| {
            wanted(&m, "t", all, open)
                .into_iter()
                .find(|w| w.key == "t#0")
                .map(|w| w.open)
        };
        assert_eq!(latest(false, false), Some(false));
        assert_eq!(latest(false, true), Some(true));
        // Its own window shows it whatever the reader does.
        assert_eq!(latest(true, false), Some(true));
    }
}
