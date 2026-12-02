use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use sha2::{Digest, Sha256};

use super::protocol::{DENIED, Draft, Reply, SessionKey};

const PAIRING_TIME: Duration = Duration::from_secs(120);
const ACCESS_TIME: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Account {
    pub(crate) id: String,
    pub(crate) email: String,
    pub(crate) generation: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pairing {
    session: SessionKey,
    sequence: u64,
    expires: Instant,
    purpose: &'static str,
}

impl Pairing {
    pub(crate) fn code(self) -> String {
        let mut digest = Sha256::new();
        digest.update(self.session.0);
        digest.update(self.sequence.to_le_bytes());
        digest.update(self.purpose.as_bytes());
        let hash = digest.finalize();
        format!(
            "{:02X}{:02X}-{:02X}{:02X}",
            hash[0], hash[1], hash[2], hash[3]
        )
    }
}

pub(crate) type Access = Grants<Account, Draft>;
pub(crate) type Grant = ScopeGrant<Account>;
pub(crate) type Review = ScopeReview<Account, Draft>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ScopeGrant<S> {
    session: SessionKey,
    sequence: u64,
    pub(crate) scope: S,
    expires: Instant,
}

pub(crate) enum ScopeReview<S, P> {
    Pair(Pairing),
    Connected(ScopeGrant<S>, Option<Arc<P>>),
}

enum State<S, P> {
    Pending(Pairing),
    Active {
        grant: ScopeGrant<S>,
        draft: Option<Arc<P>>,
    },
}

pub(crate) struct Grants<S, P> {
    state: Option<State<S, P>>,
    sequence: u64,
}

impl<S, P> Default for Grants<S, P> {
    fn default() -> Self {
        Self {
            state: None,
            sequence: 0,
        }
    }
}

pub(crate) enum ProposalError {
    Revoked,
    Pending,
}

impl<S: Clone + Eq, P> Grants<S, P> {
    fn expire(&mut self, now: Instant) {
        let expires = match &self.state {
            Some(State::Pending(pairing)) => pairing.expires,
            Some(State::Active { grant, .. }) => grant.expires,
            None => return,
        };
        if now >= expires {
            self.state = None;
        }
    }

    pub(crate) fn pair(&mut self, session: SessionKey, now: Instant) -> Reply {
        self.pair_for(session, now, "mail", "Select the desired mail account in Nimbra. Open Assistant Access and verify this code before approving.")
    }

    pub(crate) fn pair_for(
        &mut self,
        session: SessionKey,
        now: Instant,
        purpose: &'static str,
        next: &str,
    ) -> Reply {
        self.expire(now);
        match &self.state {
            Some(State::Active { grant, .. }) if grant.session == session => {
                return Reply::Ok(json!({"status": "approved"}));
            }
            Some(State::Pending(pairing)) if pairing.session == session => {
                return pairing_reply(*pairing, next);
            }
            Some(_) => return Reply::error("Another assistant is pending or connected in Nimbra."),
            None => {}
        }
        self.sequence = self.sequence.wrapping_add(1);
        let pairing = Pairing {
            session,
            sequence: self.sequence,
            expires: now + PAIRING_TIME,
            purpose,
        };
        self.state = Some(State::Pending(pairing));
        pairing_reply(pairing, next)
    }

    pub(crate) fn status(&mut self, now: Instant) -> Option<ScopeReview<S, P>> {
        self.expire(now);
        match self.state.as_ref()? {
            State::Pending(pairing) => Some(ScopeReview::Pair(*pairing)),
            State::Active { grant, draft } => {
                Some(ScopeReview::Connected(grant.clone(), draft.clone()))
            }
        }
    }

    pub(crate) fn approve(&mut self, pairing: Pairing, scope: S, now: Instant) -> bool {
        self.expire(now);
        if matches!(&self.state, Some(State::Pending(current)) if *current == pairing) {
            self.state = Some(State::Active {
                grant: ScopeGrant {
                    session: pairing.session,
                    sequence: pairing.sequence,
                    scope,
                    expires: now + ACCESS_TIME,
                },
                draft: None,
            });
            return true;
        }
        false
    }

    pub(crate) fn dismiss(&mut self, pairing: Pairing) {
        if matches!(&self.state, Some(State::Pending(current)) if *current == pairing) {
            self.state = None;
        }
    }

    pub(crate) fn disconnect(&mut self, grant: &ScopeGrant<S>) {
        if matches!(&self.state, Some(State::Active { grant: current, .. }) if current == grant) {
            self.state = None;
        }
    }

    pub(crate) fn close(&mut self, session: SessionKey) {
        let owner = match &self.state {
            Some(State::Pending(pairing)) => pairing.session,
            Some(State::Active { grant, .. }) => grant.session,
            None => return,
        };
        if owner == session {
            self.state = None;
        }
    }

    pub(crate) fn grant(&mut self, session: SessionKey, now: Instant) -> Option<ScopeGrant<S>> {
        self.expire(now);
        match &self.state {
            Some(State::Active { grant, .. }) if grant.session == session => Some(grant.clone()),
            _ => None,
        }
    }

    pub(crate) fn is_current(&mut self, grant: &ScopeGrant<S>, now: Instant) -> bool {
        self.grant(grant.session, now).as_ref() == Some(grant)
    }

    pub(crate) fn put(&mut self, grant: &ScopeGrant<S>, draft: P) -> Result<(), ProposalError> {
        let Some(State::Active {
            grant: current,
            draft: slot,
        }) = &mut self.state
        else {
            return Err(ProposalError::Revoked);
        };
        if current != grant {
            return Err(ProposalError::Revoked);
        }
        if slot.is_some() {
            return Err(ProposalError::Pending);
        }
        *slot = Some(Arc::new(draft));
        Ok(())
    }

    pub(crate) fn take_draft(
        &mut self,
        grant: &ScopeGrant<S>,
        expected: &Arc<P>,
    ) -> Option<Arc<P>> {
        let Some(State::Active {
            grant: current,
            draft,
        }) = &mut self.state
        else {
            return None;
        };
        if current != grant
            || !draft
                .as_ref()
                .is_some_and(|draft| Arc::ptr_eq(draft, expected))
        {
            return None;
        }
        draft.take()
    }
}

impl Access {
    pub(crate) fn session_is_current(
        &mut self,
        grant: &Grant,
        account: Option<&Account>,
        now: Instant,
    ) -> bool {
        let Some(current) = self.grant(grant.session, now) else {
            return false;
        };
        if account != Some(&current.scope) {
            self.disconnect(&current);
            return false;
        }
        current == *grant
    }

    pub(crate) fn stage(&mut self, grant: &Grant, draft: Draft) -> Reply {
        if !valid_draft(&draft) {
            return Reply::error(
                "Use unique bare email addresses, a single-line subject and a plain-text body within the documented limits.",
            );
        }
        match self.put(grant, draft) {
            Ok(()) => Reply::Ok(json!({
                "status": "pending_review",
                "next": "Open Assistant Access in Nimbra to review the draft in the composer."
            })),
            Err(ProposalError::Revoked) => Reply::error(DENIED),
            Err(ProposalError::Pending) => {
                Reply::error("Review or discard the pending draft in Nimbra first.")
            }
        }
    }
}

fn pairing_reply(pairing: Pairing, next: &str) -> Reply {
    Reply::Ok(json!({
        "status": "pending",
        "code": pairing.code(),
        "next": next
    }))
}

fn valid_draft(draft: &Draft) -> bool {
    if draft.subject.len() > 512
        || draft.subject.chars().any(char::is_control)
        || draft.body.len() > 16_384
        || draft.body.split('\n').take(401).count() > 400
        || draft
            .body
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return false;
    }
    [&draft.to, &draft.cc, &draft.bcc]
        .into_iter()
        .all(|addresses| {
            let mut seen = HashSet::new();
            addresses.len() <= 25
                && addresses.iter().all(|address| {
                    nimbra_core::mail::is_address(address)
                        && seen.insert(address.to_ascii_lowercase())
                })
        })
}
