//! The native consent and draft review surface for the local bridge.

use super::*;
use crate::mcp::{
    self, Account, Command, Draft, Envelope, Grant, Reply, Request, Review, SessionKey, calendar,
};
use gpui::{PromptButton, PromptLevel, WindowHandle};
use std::time::Instant;

#[path = "mcp_workspace.rs"]
mod workspace;
pub(super) use workspace::{
    WorkspaceRequest as CalendarWorkspaceRequest, handle as calendar_workspace,
};

actions!(nimbra, [AssistantAccess]);

pub(crate) fn install(window: WindowHandle<Nimbra>, cx: &mut App) {
    let incoming = mcp::listen();
    let available = incoming.is_ok();
    cx.on_action(move |_: &AssistantAccess, cx| {
        let _ = window.update(cx, |this, window, cx| {
            this.assistant_access(available, window, cx)
        });
    });
    let Ok(mut incoming) = incoming else { return };
    cx.spawn(async move |cx| {
        use futures::StreamExt as _;
        while let Some(incoming) = incoming.next().await {
            let envelope = incoming.envelope;
            let response = match window.update(cx, |this, _, _| this.assistant_request(envelope)) {
                Ok(Dispatch::Reply(response)) => response,
                Ok(Dispatch::Read {
                    grant,
                    client,
                    db,
                    command,
                }) => {
                    let (client, response) = cx
                        .background_executor()
                        .spawn(async move {
                            let response = mcp::read_mail(&db, &*client, command);
                            (client, response)
                        })
                        .await;
                    let authorized = window
                        .update(cx, |this, _, _| {
                            this.assistant_grant_current(&grant)
                                && this
                                    .client_for(Some(&this.account_id))
                                    .is_some_and(|current| Arc::ptr_eq(&current, &client))
                        })
                        .unwrap_or(false);
                    if authorized { response } else { mcp::denied() }
                }
                Ok(Dispatch::Calendar { grant, command }) => {
                    let scope = grant.scope.clone();
                    let outcome = cx.background_executor().spawn(async move {
                        calendar::Client::from_build()?.run(&scope, command)
                    }).await;
                    window.update(cx, |this, _, _| {
                        if !this.mcp_calendar.is_current(&grant, Instant::now()) {
                            return Reply::error(calendar::DENIED);
                        }
                        match outcome {
                            Ok(calendar::Completed::Data(data)) => Reply::Ok(data),
                            Ok(calendar::Completed::Proposal(proposal)) => match this.mcp_calendar.put(&grant, proposal) {
                                Ok(()) => Reply::Ok(serde_json::json!({
                                    "status": "pending_review",
                                    "next": "Open Assistant calendar access in Account and calendars to review the proposal in the editor."
                                })),
                                Err(mcp::ProposalError::Revoked) => Reply::error(calendar::DENIED),
                                Err(mcp::ProposalError::Pending) => Reply::error("Review or discard the pending calendar proposal first."),
                            },
                            Err(error) => Reply::error(error),
                        }
                    }).unwrap_or_else(|_| Reply::error(calendar::DENIED))
                }
                Ok(Dispatch::CalendarPair { grant, session }) => {
                    let current = cx.background_executor().spawn(async move {
                        calendar::Client::from_build()?.identity()
                    }).await;
                    window.update(cx, |this, _, _| {
                        if current.as_ref().ok() != Some(&grant.scope.identity) {
                            this.mcp_calendar.disconnect(&grant);
                        }
                        calendar::pair(&mut this.mcp_calendar, session, Instant::now())
                    }).unwrap_or_else(|_| Reply::error(calendar::DENIED))
                }
                Err(_) => Reply::error("Nimbra's main window is unavailable."),
            };
            let _ = incoming.respond.send(response);
        }
    })
    .detach();
}

enum Dispatch {
    Reply(Reply),
    Read {
        grant: Grant,
        client: Arc<mail::Client>,
        db: Arc<nimbra_core::mailstore::MailStore>,
        command: Command,
    },
    Calendar {
        grant: calendar::CalendarGrant,
        command: Command,
    },
    CalendarPair {
        grant: calendar::CalendarGrant,
        session: SessionKey,
    },
}

impl Nimbra {
    fn assistant_account(&self) -> Option<Account> {
        if self.is_demo() || self.client_for(Some(&self.account_id)).is_none() {
            return None;
        }
        Some(Account {
            id: self.account_id.clone(),
            email: self.email_of(&self.account_id)?,
            generation: self.account_gen,
        })
    }

    fn assistant_grant_current(&mut self, grant: &Grant) -> bool {
        let account = self.assistant_account();
        self.mcp_access
            .session_is_current(grant, account.as_ref(), Instant::now())
    }

    fn assistant_request(&mut self, envelope: Envelope) -> Dispatch {
        let session = envelope.session;
        let now = Instant::now();
        let reply = match envelope.request {
            Request::Pair => {
                if let Some(Review::Connected(grant, _)) = self.mcp_access.status(now) {
                    self.assistant_grant_current(&grant);
                }
                self.mcp_access.pair(session, now)
            }
            Request::PairCalendar => {
                if let Some(calendar::CalendarReview::Connected(grant, _)) =
                    self.mcp_calendar.status(now)
                {
                    return Dispatch::CalendarPair { grant, session };
                }
                calendar::pair(&mut self.mcp_calendar, session, now)
            }
            Request::Close => {
                self.mcp_access.close(session);
                self.mcp_calendar.close(session);
                Reply::Ok(serde_json::json!({"status": "closed"}))
            }
            Request::Call(
                command @ (Command::SearchEvents(_)
                | Command::ReadEvent(_)
                | Command::PrepareEvent(_)),
            ) => {
                return match self.mcp_calendar.grant(session, now) {
                    Some(grant) => Dispatch::Calendar { grant, command },
                    None => Dispatch::Reply(Reply::error(calendar::DENIED)),
                };
            }
            Request::Call(command) => {
                let Some(grant) = self.mcp_access.grant(session, now) else {
                    return Dispatch::Reply(mcp::denied());
                };
                if !self.assistant_grant_current(&grant) {
                    return Dispatch::Reply(mcp::denied());
                }
                match command {
                    Command::PrepareMailDraft(draft) => self.mcp_access.stage(&grant, draft),
                    Command::SearchMail(_) | Command::ReadMail(_) => {
                        let Some(client) = self.client_for(Some(&self.account_id)) else {
                            return Dispatch::Reply(mcp::denied());
                        };
                        let Some(db) = self.db_of(&self.account_id) else {
                            return Dispatch::Reply(Reply::error(
                                "The selected account's encrypted mail index is not ready.",
                            ));
                        };
                        return Dispatch::Read {
                            grant,
                            client,
                            db,
                            command,
                        };
                    }
                    _ => unreachable!("Calendar commands are routed to their separate grant"),
                }
            }
        };
        Dispatch::Reply(reply)
    }

    fn assistant_access(&mut self, available: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp_prompt_open {
            return;
        }
        let status = self.mcp_access.status(Instant::now());
        match status {
            Some(Review::Pair(pairing)) => {
                let Some(account) = self.assistant_account() else {
                    drop(window.prompt(
                        PromptLevel::Info,
                        "Assistant Access",
                        Some("Select a connected mail account before approving assistant access."),
                        &["OK"],
                        cx,
                    ));
                    return;
                };
                let detail = format!(
                    "Verify that the assistant shows code {}. Allow it to search and read mail and propose drafts for {} for one hour?",
                    pairing.code(),
                    account.email
                );
                let choice = window.prompt(
                    PromptLevel::Info,
                    "Approve assistant access?",
                    Some(&detail),
                    &[
                        PromptButton::cancel("Deny"),
                        PromptButton::ok("Allow Access"),
                    ],
                    cx,
                );
                self.mcp_prompt_open = true;
                cx.spawn(async move |this, cx| {
                    let answer = choice.await;
                    let _ = this.update(cx, |this, _| {
                        this.mcp_prompt_open = false;
                        if answer == Ok(1) && this.assistant_account().as_ref() == Some(&account) {
                            this.mcp_access.approve(pairing, account, Instant::now());
                        } else {
                            this.mcp_access.dismiss(pairing);
                        }
                    });
                })
                .detach();
            }
            Some(Review::Connected(grant, draft)) if self.assistant_grant_current(&grant) => {
                let buttons = if draft.is_some() {
                    vec![
                        PromptButton::cancel("Cancel"),
                        PromptButton::new("Open Draft"),
                        PromptButton::new("Discard Proposal"),
                        PromptButton::new("Disconnect"),
                    ]
                } else {
                    vec![
                        PromptButton::cancel("Cancel"),
                        PromptButton::ok("Disconnect"),
                    ]
                };
                let detail = if draft.is_some() {
                    "A draft is ready to review in the composer."
                } else {
                    "The approved assistant can search and read the selected account and propose drafts."
                };
                let choice = window.prompt(
                    PromptLevel::Info,
                    "Assistant Access",
                    Some(detail),
                    &buttons,
                    cx,
                );
                self.mcp_prompt_open = true;
                cx.spawn(async move |this, cx| {
                    let answer = choice.await;
                    let _ = this.update(cx, |this, cx| {
                        this.mcp_prompt_open = false;
                        if !this.assistant_grant_current(&grant) {
                            return;
                        }
                        match (answer, draft) {
                            (Ok(1), Some(draft)) => this.review_assistant_draft(&grant, &draft, cx),
                            (Ok(2), Some(draft)) => {
                                this.mcp_access.take_draft(&grant, &draft);
                            }
                            (Ok(1), None) | (Ok(3), Some(_)) => this.mcp_access.disconnect(&grant),
                            _ => {}
                        }
                    });
                })
                .detach();
            }
            _ => {
                let detail = if available {
                    "There is no active assistant connection. Ask your assistant to request access."
                } else {
                    "The local assistant bridge is unavailable. Use the first open Nimbra window or restart the app."
                };
                drop(window.prompt(
                    PromptLevel::Info,
                    "Assistant Access",
                    Some(detail),
                    &["OK"],
                    cx,
                ));
            }
        }
    }

    fn review_assistant_draft(
        &mut self,
        grant: &Grant,
        expected: &Arc<Draft>,
        cx: &mut Context<Self>,
    ) {
        // Preserve the user's existing composer and the exact staged draft on a busy window.
        if self.compose.is_some() || self.modal_open() || self.palette {
            self.notice = Some(
                "Close the current message or dialog before opening the assistant's draft.".into(),
            );
            cx.notify();
            return;
        }
        let Some(draft) = self.mcp_access.take_draft(grant, expected) else {
            return;
        };
        self.edit_draft(
            mail::Draft {
                id: String::new(),
                thread_id: String::new(),
                to: draft.to.join(", "),
                cc: draft.cc.join(", "),
                bcc: draft.bcc.join(", "),
                attachments: Vec::new(),
                subject: draft.subject.clone(),
                // The native plain editor uses lines(), which treats the last newline as a delimiter.
                body: format!("{}\n", draft.body),
                quoted: None,
                html: None,
                reply: None,
            },
            Some(self.account_id.clone()),
            cx,
        );
        if let Some(composer) = &mut self.compose {
            // This proposal has never been saved. Preserve the plain-text proposal, including
            // whitespace and blank lines, using the existing native plain editor.
            composer.draft_id = None;
            composer.keep_draft = false;
            composer.rich = false;
            composer.load = None;
            composer.focus_body = false;
            self.pending_focus = Some(composer.subject.read(cx).focus_handle(cx));
            cx.notify();
        }
    }
}
