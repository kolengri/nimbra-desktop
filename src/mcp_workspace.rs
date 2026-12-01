//! Bridge between native calendar consent and the bundled workspace.

use std::sync::Arc;
use std::time::Instant;

use gpui::{AnyWindowHandle, AsyncApp, Entity, PromptButton, PromptLevel};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Nimbra;
use crate::mcp::calendar::{
    self, CalendarGrant, CalendarReview, Client, Identity, Proposal, Target,
};

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(in crate::app) enum WorkspaceRequest {
    Status {
        user_id: String,
        target: Option<Target>,
    },
    Approve {
        user_id: String,
        target: Target,
        code: String,
    },
    Deny {
        user_id: String,
        code: String,
    },
    Review {
        user_id: String,
        target: Target,
        proposal_id: String,
    },
    CheckCommit {
        user_id: String,
        target: Target,
        proposal_id: String,
        operation: String,
    },
    Finish {
        user_id: String,
        target: Target,
        proposal_id: String,
    },
    Disconnect {
        user_id: String,
    },
}

impl WorkspaceRequest {
    fn user(&self) -> &str {
        match self {
            Self::Status { user_id, .. }
            | Self::Approve { user_id, .. }
            | Self::Deny { user_id, .. }
            | Self::Review { user_id, .. }
            | Self::CheckCommit { user_id, .. }
            | Self::Finish { user_id, .. }
            | Self::Disconnect { user_id, .. } => user_id,
        }
    }
}

pub(in crate::app) async fn handle(
    owner: &Entity<Nimbra>,
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
    request: WorkspaceRequest,
) -> Result<Value, String> {
    let identity = identity_from_workspace(cx).await?;
    if identity.user != request.user() {
        return Err(calendar::DENIED.into());
    }
    let status = owner
        .update(cx, |this, _| {
            this.calendar_session_changed(Some(&identity));
            this.mcp_calendar.status(Instant::now())
        })
        .map_err(|_| calendar::DENIED)?;
    match request {
        WorkspaceRequest::Status { target, .. } => Ok(match status {
            Some(CalendarReview::Pair(pairing)) => {
                json!({"status": "pending", "code": pairing.code()})
            }
            Some(CalendarReview::Connected(grant, proposal)) => {
                let selected = target.as_ref() == Some(&grant.scope.target);
                json!({
                    "status": "approved",
                    "selected": selected,
                    "accountName": grant.scope.account_label,
                    "calendarName": grant.scope.calendar_label,
                    "proposalId": proposal.filter(|_| selected).map(|p| p.id.clone())
                })
            }
            None => json!({"status": "idle"}),
        }),
        WorkspaceRequest::Approve { target, code, .. } => {
            let Some(CalendarReview::Pair(pairing)) = status else {
                return Err("The calendar pairing request expired.".into());
            };
            if pairing.code() != code {
                return Err("The calendar pairing request changed. Verify its new code.".into());
            }
            let user = identity.user.clone();
            let scope = cx
                .background_executor()
                .spawn(async move { Client::from_build()?.authorize(&user, target) })
                .await?;
            if scope.identity != identity {
                return Err(calendar::DENIED.into());
            }

            let detail = format!(
                "Verify code {}. Allow this assistant to read calendar “{}” in “{}” for {}? Changes will be reviewed separately in this workspace.",
                pairing.code(),
                scope.calendar_label,
                scope.account_label,
                scope.user_label
            );
            let answer = window
                .update(cx, |_, window, cx| {
                    window.prompt(
                        PromptLevel::Info,
                        "Approve assistant calendar access?",
                        Some(&detail),
                        &[
                            PromptButton::cancel("Deny"),
                            PromptButton::ok("Allow Calendar Access"),
                        ],
                        cx,
                    )
                })
                .map_err(|_| calendar::DENIED)?;
            if answer.await != Ok(1) {
                owner
                    .update(cx, |this, _| this.mcp_calendar.dismiss(pairing))
                    .map_err(|_| calendar::DENIED)?;
                return Ok(json!({"status": "denied"}));
            }
            if identity_from_workspace(cx).await? != scope.identity {
                return Err(calendar::DENIED.into());
            }
            let approved = owner
                .update(cx, |this, _| {
                    this.mcp_calendar.approve(pairing, scope, Instant::now())
                })
                .map_err(|_| calendar::DENIED)?;
            if !approved {
                return Err("The calendar pairing request expired.".into());
            }
            Ok(json!({"status": "approved"}))
        }
        WorkspaceRequest::Deny { code, .. } => {
            if let Some(CalendarReview::Pair(pairing)) = status
                && pairing.code() == code
            {
                owner
                    .update(cx, |this, _| this.mcp_calendar.dismiss(pairing))
                    .map_err(|_| calendar::DENIED)?;
            }
            Ok(Value::Null)
        }
        WorkspaceRequest::Review {
            target,
            proposal_id,
            ..
        } => {
            let (grant, proposal) = selected_proposal(status, &identity, &target, &proposal_id)?;
            let scope = grant.scope.clone();
            let check = Arc::clone(&proposal);
            cx.background_executor()
                .spawn(async move { Client::from_build()?.verify_review(&scope, &check) })
                .await?;
            let current = owner
                .update(cx, |this, _| {
                    let latest = this.mcp_calendar.status(Instant::now());
                    selected_proposal(latest, &identity, &target, &proposal_id).is_ok_and(
                        |(current, pending)| current == grant && Arc::ptr_eq(&pending, &proposal),
                    )
                })
                .map_err(|_| calendar::DENIED)?;
            if !current {
                return Err(calendar::DENIED.into());
            }
            serde_json::to_value(&*proposal).map_err(|_| "The proposal could not be opened.".into())
        }
        WorkspaceRequest::CheckCommit {
            target,
            proposal_id,
            operation,
            ..
        } => {
            let (_, proposal) = selected_proposal(status, &identity, &target, &proposal_id)?;
            if proposal.action != operation {
                return Err(calendar::DENIED.into());
            }
            Ok(Value::Null)
        }
        WorkspaceRequest::Finish {
            target,
            proposal_id,
            ..
        } => {
            let (grant, proposal) = selected_proposal(status, &identity, &target, &proposal_id)?;
            owner
                .update(cx, |this, _| {
                    this.mcp_calendar.take_draft(&grant, &proposal)
                })
                .map_err(|_| calendar::DENIED)?;
            Ok(Value::Null)
        }
        WorkspaceRequest::Disconnect { .. } => {
            if let Some(CalendarReview::Connected(grant, _)) = status {
                owner
                    .update(cx, |this, _| this.mcp_calendar.disconnect(&grant))
                    .map_err(|_| calendar::DENIED)?;
            }
            Ok(Value::Null)
        }
    }
}

async fn identity_from_workspace(cx: &mut AsyncApp) -> Result<Identity, &'static str> {
    cx.background_executor()
        .spawn(async move { Client::from_build()?.identity() })
        .await
}

fn selected_proposal(
    status: Option<CalendarReview>,
    identity: &Identity,
    target: &Target,
    proposal_id: &str,
) -> Result<(CalendarGrant, Arc<Proposal>), &'static str> {
    match status {
        Some(CalendarReview::Connected(grant, Some(proposal)))
            if grant.scope.identity == *identity
                && grant.scope.target == *target
                && proposal.id == proposal_id =>
        {
            Ok((grant, proposal))
        }
        _ => Err("Select the approved calendar and open the current proposal again."),
    }
}

impl Nimbra {
    pub(in crate::app) fn calendar_session_changed(&mut self, identity: Option<&Identity>) {
        if let Some(CalendarReview::Connected(grant, _)) = self.mcp_calendar.status(Instant::now())
            && identity != Some(&grant.scope.identity)
        {
            self.mcp_calendar.disconnect(&grant);
        }
    }
}
