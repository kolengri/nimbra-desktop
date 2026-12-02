//! Scheduled on screen: its rows (each scheduled message, from its list and its draft), the
//! actions on the open one (Send now, Change time, Cancel schedule), and keeping the
//! sidebar and the list in step with the send-later lists in the accounts' stores.

use super::*;
use crate::scheduled_box::{self, Waiting};

/// How the ids of Scheduled's rows start: never a provider's thread id, so nothing on a
/// row is ever asked of the provider as a thread (`client_at`).
pub(super) const SCHEDULED_ROW: &str = "nimbra-scheduled-";

/// Whether a row is one of Scheduled's.
pub(super) fn scheduled_row(id: &str) -> bool {
    id.starts_with(SCHEDULED_ROW)
}

impl Nimbra {
    /// Every message waiting to be sent, for the account shown or (`every`) for all of them,
    /// soonest first.
    pub(super) fn waiting(&self, every: bool) -> Vec<Waiting> {
        let shown = self.account_id.as_str();
        let lists = std::iter::once((shown, self.scheduled.as_slice())).chain(
            self.scheduled_away
                .iter()
                .filter(|(keeper, _)| keeper.as_str() != shown)
                .map(|(keeper, list)| (keeper.as_str(), list.as_slice())),
        );
        scheduled_box::waiting(lists, shown, every)
            .into_iter()
            .filter(|w| {
                let client = self.client_for(Some(&w.account));
                let owner = self.delivery_owner(&w.account, client.as_ref());
                crate::sending::DeliveryOwner::same(owner.as_ref(), w.item.owner.as_ref())
            })
            .collect()
    }

    /// How many the sidebar's Scheduled counts: the account shown's, or under All inboxes
    /// every account's. Scheduled is listed only while this is more than zero.
    pub(super) fn waiting_count(&self) -> usize {
        self.waiting(self.every_mode()).len()
    }

    /// Scheduled's rows, soonest first.
    pub(super) fn scheduled_rows(&self) -> Vec<Mail> {
        let every = self.mailbox.is_every();
        self.waiting(every)
            .iter()
            .map(|w| self.scheduled_mail(w, every))
            .collect()
    }

    fn scheduled_mail(&self, w: &Waiting, every: bool) -> Mail {
        let draft = self.scheduled_drafts.get(w);
        let mut row = crate::data::Row {
            id: Some(format!("{SCHEDULED_ROW}{}", w.item.draft_id)),
            subject: w.item.subject.clone(),
            // Drawn from what is here: there is nothing to fetch for it.
            loaded: true,
            timestamp_ms: w.item.at_ms,
            labels: vec![SCHEDULED_LABEL.to_string()],
            ..Default::default()
        };
        if every || w.account != self.account_id {
            row.account = Some(w.account.clone());
        }
        // The sample's own address with sample data, never the real account's.
        let (my_name, me) = if self.is_demo() {
            ("Luan Gjokaj".to_string(), "luan@example.com".to_string())
        } else {
            (String::new(), self.email_of(&w.account).unwrap_or_default())
        };
        match draft {
            Some((_, draft)) => {
                if !draft.subject.trim().is_empty() {
                    row.subject = draft.subject.clone();
                }
                row.sender = scheduled_box::to_line(&draft.to, &draft.cc);
                row.snippet = scheduled_box::preview(&draft.body);
                let html = draft
                    .html
                    .clone()
                    .unwrap_or_else(|| crate::editor::text_to_html(&draft.body));
                row.body = rich::from_html(&html).into();
                row.html = Some(html);
                row.header = crate::data::Header {
                    from: mail::Person {
                        name: my_name,
                        address: me,
                    },
                    to: people(&draft.to),
                    cc: people(&draft.cc),
                    own_copy: true,
                    ..Default::default()
                };
                row.header.attachments = draft.attachments.clone();
            }
            None => {
                row.sender = "To: …".to_string();
                row.header.own_copy = true;
            }
        }
        row.participants = row.sender.clone();
        let first = row
            .header
            .to
            .first()
            .map(|p| {
                if p.name.is_empty() {
                    p.address.clone()
                } else {
                    p.name.clone()
                }
            })
            .unwrap_or_default();
        let mut mail = Mail::from(row);
        mail.scheduled_page = draft.map(|(request, _)| format!("scheduled-{request}"));
        mail.initials = crate::data::initials(&first).into();
        mail.tone = crate::data::tone_for(&first);
        mail.time = scheduled_box::sends(w.item.at_ms).into();
        mail.yesterday = false;
        mail
    }

    /// The scheduled message the open row stands for.
    pub(super) fn open_waiting(&self) -> Option<Waiting> {
        let mail = self.mails.get(self.selected)?;
        let draft_id = mail.id.as_deref()?.strip_prefix(SCHEDULED_ROW)?;
        let account = self.account_of(mail).to_string();
        self.waiting(true)
            .into_iter()
            .find(|w| w.account == account && w.item.draft_id == draft_id)
    }

    /// When the draft in this row of Drafts is scheduled to send, if it is: its row says so,
    /// and opening it keeps the time (`composer_saved`).
    pub(super) fn scheduled_draft_at(&self, mail: &Mail) -> Option<i64> {
        if self.mailbox.base() != View::Drafts || self.is_demo() {
            return None;
        }
        let thread = mail.id.as_deref()?;
        let account = self.account_of(mail);
        let by_id = self
            .saved_drafts
            .get(&(message_window::key_of(mail), account.to_string()))
            .cloned();
        self.waiting(true)
            .into_iter()
            .find(|w| {
                w.account == account
                    && (by_id.as_deref() == Some(w.item.draft_id.as_str())
                        || self
                            .scheduled_drafts
                            .get(w)
                            .is_some_and(|(_, draft)| draft.thread_id == thread))
            })
            .map(|w| w.item.at_ms)
    }

    /// Whether Scheduled is the open mailbox.
    pub(super) fn in_scheduled(&self) -> bool {
        self.mailbox.base() == View::Scheduled
    }

    /// The lists changed (read again, a message sent, its time changed): Scheduled shows
    /// them as they are now, and goes away (to the Inbox) once nothing waits there.
    pub(super) fn scheduled_changed(&mut self, cx: &mut Context<Self>) {
        let sig = self.waiting(true);
        let changed = sig != self.waiting_shown;
        self.waiting_shown = sig;
        self.fetch_scheduled_drafts(cx);
        if !changed {
            return;
        }
        if self.in_scheduled() {
            let left = self.waiting(self.mailbox.is_every()).len();
            if scheduled_box::leaves(true, left) {
                let inbox = if self.mailbox.is_every() {
                    View::ALL_INBOXES
                } else {
                    View::Inbox
                };
                self.select_mailbox(inbox, cx);
            } else {
                self.show_scheduled(cx);
            }
        }
        cx.notify();
    }

    /// Puts Scheduled's rows on screen, keeping the open one.
    pub(super) fn show_scheduled(&mut self, cx: &mut Context<Self>) {
        if self.is_demo() {
            // The sample's rows are part of its one list (`shows`): ones no longer waiting
            // are taken out of it.
            let waiting: HashMap<String, i64> = self
                .waiting(true)
                .into_iter()
                .map(|w| (format!("{SCHEDULED_ROW}{}", w.item.draft_id), w.item.at_ms))
                .collect();
            for (i, mail) in self.mails.iter_mut().enumerate() {
                let Some(id) = mail.id.clone().filter(|id| scheduled_row(id)) else {
                    continue;
                };
                match waiting.get(&id) {
                    // Its time may have changed.
                    Some(&at) => {
                        mail.timestamp_ms = at;
                        mail.time = scheduled_box::sends(at).into();
                        self.done[i] = false;
                    }
                    None => self.done[i] = true,
                }
            }
            if self.done.get(self.selected) == Some(&true) {
                self.selected = self.visible().first().copied().unwrap_or(0);
            }
            cx.notify();
            return;
        }
        let notice = self.notice.clone();
        let rows = self.scheduled_rows();
        self.install(rows, cx);
        // Listing clears what was said; what was just done here is still worth saying.
        self.notice = notice;
    }

    /// The drafts behind what is waiting, fetched once each (for the rows' recipients and
    /// text). One that cannot be fetched keeps its row from the list alone.
    pub(super) fn fetch_scheduled_drafts(&mut self, cx: &mut Context<Self>) {
        if self.is_demo() {
            return;
        }
        for w in self.waiting(true) {
            let Some(client) = self.client_for(Some(&w.account)) else {
                continue;
            };
            let Some(request) = self.scheduled_drafts.begin(&w) else {
                continue;
            };
            let generation = self.account_gen;
            cx.spawn(async move |this, cx| {
                let id = w.item.draft_id.clone();
                let fetched = cx
                    .background_executor()
                    .spawn(async move { client.draft(&id) })
                    .await;
                this.update(cx, |this, cx| {
                    let draft = fetched.ok().filter(|_| this.account_gen == generation);
                    if this.scheduled_drafts.finish(&w, request, draft) {
                        if this.in_scheduled() {
                            this.show_scheduled(cx);
                        }
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// The other accounts' send-later lists, read off the main thread (for Scheduled under
    /// All inboxes, and a draft of the shown account kept in another's list).
    pub(super) fn read_scheduled_away(&mut self, cx: &mut Context<Self>) {
        let stores: Vec<(String, Arc<crate::store::Store>)> = self
            .other_stores
            .iter()
            .filter(|(account, _)| **account != self.account_id)
            .map(|(account, store)| (account.clone(), store.clone()))
            .collect();
        let generation = self.account_gen;
        cx.spawn(async move |this, cx| {
            let lists = cx
                .background_executor()
                .spawn(async move {
                    stores
                        .into_iter()
                        .map(|(account, store)| (account, scheduled::list(&store)))
                        .collect::<HashMap<_, _>>()
                })
                .await;
            this.update(cx, |this, cx| {
                if this.account_gen == generation {
                    this.scheduled_away = lists;
                    this.scheduled_changed(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The lists in every store read again, after a change made here.
    pub(super) fn reread_scheduled(&mut self, cx: &mut Context<Self>) {
        self.read_scheduled(false, cx);
        self.read_scheduled_away(cx);
    }

    /// Takes a message out of the list in memory at once (the store follows).
    fn take_waiting(&mut self, keeper: &str, expected: &Scheduled) {
        let list = if keeper == self.account_id {
            &mut self.scheduled
        } else {
            match self.scheduled_away.get_mut(keeper) {
                Some(list) => list,
                None => return,
            }
        };
        list.retain(|item| !item.same_draft(expected));
    }

    /// The record of a waiting message, as its keeper's list has it.
    fn record_of(w: &Waiting, at_ms: i64) -> Scheduled {
        Scheduled {
            at_ms,
            ..w.item.clone()
        }
    }

    /// Puts a record in its keeper's list, in memory and in the store. Blocking work is off
    /// the main thread.
    fn put_waiting(&mut self, keeper: String, item: Scheduled, cx: &mut Context<Self>) {
        let list = if keeper == self.account_id {
            Some(&mut self.scheduled)
        } else {
            self.scheduled_away.get_mut(&keeper)
        };
        if let Some(list) = list {
            list.retain(|kept| !kept.same_draft(&item));
            list.push(item.clone());
        }
        if self.is_demo() {
            self.scheduled_changed(cx);
            return;
        }
        let Some(store) = self.store_of(&keeper) else {
            self.tell(STORE_UNAVAILABLE);
            return;
        };
        let writing = self.writes.begin();
        cx.spawn(async move |this, cx| {
            let added = cx
                .background_executor()
                .spawn(async move {
                    let _writing = writing;
                    scheduled::add(&store, item)
                })
                .await;
            this.update(cx, |this, cx| {
                if added.is_err() {
                    this.tell("The schedule could not be saved.");
                }
                this.reread_scheduled(cx);
                this.watch_schedule(cx);
            })
            .ok();
        })
        .detach();
        self.scheduled_changed(cx);
    }

    /// Cancel schedule: the open message stays in Drafts, unsent. Undo (Z) schedules it
    /// again for the same time.
    pub(super) fn cancel_schedule(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.open_waiting() else {
            return;
        };
        if self.sending_scheduled.contains(&w.item.draft_id) {
            self.tell("It is being sent now.");
            cx.notify();
            return;
        }
        let record = Self::record_of(&w, w.item.at_ms);
        self.drop_schedule(&w, cx);
        self.offer_undo("Schedule cancelled. It is in Drafts.", cx);
        // After the pill: offering it forgets what Z did before.
        self.undo_unscheduled = Some((w.keeper.clone(), record));
        cx.notify();
    }

    /// Takes a message off its keeper's list, in memory at once and in the store.
    fn drop_schedule(&mut self, w: &Waiting, cx: &mut Context<Self>) {
        self.take_waiting(&w.keeper, &w.item);
        if !self.is_demo() {
            self.scheduled_drafts.forget(&w.account, &w.item.draft_id);
            if let Some(store) = self.store_of(&w.keeper) {
                let expected = w.item.clone();
                let writing = self.writes.begin();
                cx.spawn(async move |this, cx| {
                    let removed = cx
                        .background_executor()
                        .spawn(async move {
                            let _writing = writing;
                            scheduled::remove_item(&store, &expected)
                        })
                        .await;
                    this.update(cx, |this, cx| {
                        if removed.is_err() {
                            this.tell("The schedule could not be cancelled.");
                        }
                        this.reread_scheduled(cx);
                    })
                    .ok();
                })
                .detach();
            } else {
                self.tell(STORE_UNAVAILABLE);
            }
        }
        self.scheduled_changed(cx);
    }

    /// The waiting message whose draft this is, if any.
    pub(super) fn waiting_for(&self, account: &str, draft_id: &str) -> Option<Waiting> {
        self.waiting(true)
            .into_iter()
            .find(|w| w.account == account && w.item.draft_id == draft_id)
    }

    /// A scheduled draft opened from Drafts: the notice says its edits keep the time.
    pub(super) fn opening_scheduled_draft(&mut self, account: &str, draft_id: &str) {
        if let Some(w) = self.waiting_for(account, draft_id) {
            self.notice = Some(
                format!(
                    "This message is scheduled for {}. Your edits keep that time; Send sends it now.",
                    long_date(w.item.at_ms)
                )
                .into(),
            );
        }
    }

    /// A draft was saved (`composer_saved`): when it is a scheduled one, its schedule follows
    /// it to the id the save gave it (IMAP saves a new message), and its row is read again.
    pub(super) fn draft_resaved(
        &mut self,
        account: &str,
        before: Option<&str>,
        now: &str,
        cx: &mut Context<Self>,
    ) {
        self.scheduled_drafts.forget(account, now);
        if let Some(old) = before.filter(|old| *old != now) {
            self.scheduled_drafts.forget(account, old);
        }
        let Some(w) = before
            .and_then(|id| self.waiting_for(account, id))
            .or_else(|| self.waiting_for(account, now))
        else {
            return;
        };
        if w.item.draft_id != now {
            let mut record = Self::record_of(&w, w.item.at_ms);
            record.draft_id = now.to_string();
            self.drop_schedule(&w, cx);
            self.put_waiting(w.keeper.clone(), record, cx);
        }
        // Its edits show in Scheduled.
        self.fetch_scheduled_drafts(cx);
    }

    /// A draft sent from the composer or deleted: it has no schedule any more.
    pub(super) fn draft_used(&mut self, account: &str, draft_id: &str, cx: &mut Context<Self>) {
        if let Some(w) = self.waiting_for(account, draft_id) {
            self.drop_schedule(&w, cx);
        }
    }

    /// Z after Cancel schedule: scheduled again, for the time it had.
    pub(super) fn undo_cancel_schedule(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((keeper, item)) = self.undo_unscheduled.take() else {
            return false;
        };
        self.put_waiting(keeper, item, cx);
        true
    }

    /// Send now: the open message goes at once, from its own account.
    pub(super) fn send_scheduled_now(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.open_waiting() else {
            return;
        };
        if self.is_demo() {
            self.notice = Some("Sample mode: nothing is sent.".into());
            cx.notify();
            return;
        }
        if !self.sending_scheduled.insert(w.item.draft_id.clone()) {
            return; // on its way already
        }
        let (Some(store), Some(client)) =
            (self.store_of(&w.keeper), self.client_for(Some(&w.account)))
        else {
            self.sending_scheduled.remove(&w.item.draft_id);
            self.tell("This account is not connected right now.");
            cx.notify();
            return;
        };
        let delivery = self.delivery_for(&w.account, client);
        let working = self.writes.begin();
        let subject = short(&w.item.subject, 40);
        cx.spawn(async move |this, cx| {
            let expected = w.item.clone();
            // Goes to the network.
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let _working = working;
                    scheduled::send_authorized(&store, &delivery, &expected)
                })
                .await;
            this.update(cx, |this, cx| {
                this.sending_scheduled.remove(&w.item.draft_id);
                match outcome {
                    Some(Outcome::Sent) => this.notice = Some(format!("Sent: {subject}").into()),
                    Some(Outcome::Gone) => this.tell(format!(
                        "“{subject}” is no longer in Drafts: check Sent to see if it went out."
                    )),
                    None => this.tell(format!(
                        "“{subject}” was not sent. It stays scheduled, and is tried again at its time."
                    )),
                }
                this.reread_scheduled(cx);
                if outcome.is_some() {
                    this.refresh_sent(w.account.clone(), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// A new time was picked in Change time's menu: the open message sends then instead.
    pub(super) fn reschedule_picked(&mut self, at: i64, cx: &mut Context<Self>) {
        self.snooze_window = None;
        let Some(selected) = self.rescheduling.take() else {
            return;
        };
        if at <= chrono::Utc::now().timestamp_millis() {
            return;
        }
        let Some(w) = self
            .waiting(true)
            .into_iter()
            .find(|w| w.account == selected.account && w.item.same_draft(&selected.item))
        else {
            self.tell("It is no longer scheduled.");
            return;
        };
        if self.sending_scheduled.contains(&w.item.draft_id) {
            self.tell("It is being sent now.");
            return;
        }
        let record = Self::record_of(&w, at);
        self.put_waiting(w.keeper.clone(), record, cx);
        self.notice = Some(format!("Rescheduled for {}.", long_date(at)).into());
        cx.notify();
    }

    /// The reading pane's toolbar for a scheduled message, after the list button: Send now,
    /// Change time and Cancel schedule (also ⇧⌘S, H and ⌫), and when it sends.
    pub(super) fn scheduled_actions(
        &self,
        bar: Div,
        t: &Theme,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        use super::reading::{action_button, toolbar_rule};
        let waiting = self.open_waiting();
        let sending = waiting
            .as_ref()
            .is_some_and(|w| self.sending_scheduled.contains(&w.item.draft_id));
        let when = waiting
            .as_ref()
            .map(|w| format!("Sends {}", long_date(w.item.at_ms)))
            .unwrap_or_default();
        let anchor = self.snooze_anchor.clone();
        let send_key = crate::shortcuts::label("send-scheduled-now");
        let time_key = crate::shortcuts::label("snooze");
        let cancel_key = crate::shortcuts::label("trash");
        bar.child(div().w(dp(6.)))
            .child(
                button(
                    t,
                    ButtonKind::Primary,
                    if sending { "Sending…" } else { "Send now" },
                    None,
                )
                .id("send-scheduled-now")
                .press_soft()
                .when(sending, |b| b.opacity(0.6))
                .tooltip(tip(t.dark, "Send it now", send_key.clone()))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hint(*hovered, "Send it now", send_key.clone(), cx)
                }))
                .on_click(cx.listener(|this, _, _, cx| this.send_scheduled_now(cx))),
            )
            .child(div().w(dp(6.)))
            .child(toolbar_rule(t, 7., if narrow { 7. } else { 9. }))
            .child(
                action_button(t, "clock", "Change time", !narrow)
                    .id("change-time")
                    .relative()
                    .press(t)
                    .tooltip(tip(t.dark, "Change when it sends", time_key.clone()))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hint(*hovered, "Change when it sends", time_key.clone(), cx)
                    }))
                    // Where Change time's menu drops from, also when opened with H.
                    .child(
                        gpui::canvas(
                            move |bounds, _, _| {
                                anchor.set(Some(gpui::point(
                                    bounds.left(),
                                    bounds.bottom() + to_screen(6.),
                                )))
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_reschedule_menu(this.snooze_anchor.get(), window, cx)
                    })),
            )
            .child(
                action_button(t, "x", "Cancel schedule", !narrow)
                    .id("cancel-schedule")
                    .press(t)
                    .tooltip(tip(
                        t.dark,
                        "Cancel schedule: it stays in Drafts",
                        cancel_key.clone(),
                    ))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hint(
                            *hovered,
                            "Cancel schedule: it stays in Drafts",
                            cancel_key.clone(),
                            cx,
                        )
                    }))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_schedule(cx))),
            )
            .child(div().flex_1())
            .when(!narrow, |d| {
                d.child(div().flex_none().pr(dp(7.)).child(mono(when, t.text3)))
            })
    }

    /// What the Send later notice's View does.
    pub(super) fn notice_acted(&mut self, action: NoticeAction, cx: &mut Context<Self>) {
        self.notice = None;
        match action {
            NoticeAction::ViewScheduled => {
                if self.waiting_count() > 0 {
                    let every = self.every_mode();
                    self.leave_sidebar(cx);
                    self.select_mailbox(
                        if every {
                            View::every(View::Scheduled)
                        } else {
                            View::Scheduled
                        },
                        cx,
                    );
                }
            }
        }
        cx.notify();
    }

    /// The sample data's two scheduled messages, so Scheduled shows with NIMBRA_DEMO=1.
    pub(super) fn seed_sample_scheduled(&mut self) {
        let now = chrono::Local::now();
        let at = |days: i64, hour: u32| {
            use chrono::TimeZone;
            let date = now.date_naive() + chrono::Duration::days(days);
            chrono::Local
                .from_local_datetime(&date.and_hms_opt(hour, 0, 0).unwrap_or_default())
                .earliest()
                .map_or(0, |when| when.timestamp_millis())
        };
        let samples = crate::data::sample_scheduled();
        for (n, (draft, days, hour)) in samples.into_iter().enumerate() {
            let item = Scheduled {
                owner: None,
                draft_id: draft.id.clone(),
                at_ms: at(days, hour) + n as i64,
                subject: draft.subject.clone(),
                account: None,
            };
            let waiting = Waiting {
                account: self.account_id.clone(),
                keeper: self.account_id.clone(),
                item,
            };
            if let Some(request) = self.scheduled_drafts.begin(&waiting) {
                self.scheduled_drafts.finish(&waiting, request, Some(draft));
            }
            self.scheduled.push(waiting.item);
        }
        let rows: Vec<Mail> = self
            .waiting(false)
            .iter()
            .map(|w| self.scheduled_mail(w, false))
            .collect();
        self.done.extend(std::iter::repeat_n(false, rows.len()));
        self.mails.extend(rows);
        self.waiting_shown = self.waiting(true);
    }
}

/// A recipients field as the reader's header lists them.
fn people(field: &str) -> Vec<mail::Person> {
    scheduled_box::people(field)
        .into_iter()
        .map(|(name, address)| mail::Person { name, address })
        .collect()
}

/// The label the sample data keeps Scheduled's rows apart by (`shows`).
pub(super) const SCHEDULED_LABEL: &str = "NIMBRA_SCHEDULED";
