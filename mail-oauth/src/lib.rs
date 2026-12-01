//! The native client for restoring OAuth mailboxes from an authenticated Nimbra profile.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, ensure};
use nimbra_core::{broker, mail, settings::AccountRef};
use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

#[derive(Clone, Debug, Deserialize)]
pub struct Mailbox {
    pub id: String,
    pub provider: String,
    pub email: String,
}

#[derive(Clone)]
pub struct BrokerSession(Arc<Inner>);

struct Inner {
    url: String,
    publishable: String,
    http: ureq::Agent,
    session: Mutex<Session>,
}

#[derive(Default)]
struct Session {
    bearer: Option<Zeroizing<String>>,
    generation: u64,
    tokens: HashMap<(String, &'static str), Access>,
    refused: HashSet<(String, &'static str)>,
    allowed: HashSet<String>,
    suppressed: HashSet<String>,
}

#[derive(Deserialize)]
struct AccessReply {
    access_token: String,
    expires_at: u64,
}

struct Access {
    token: Zeroizing<String>,
    expires_at: u64,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn graphic(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn now_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

impl BrokerSession {
    pub fn new(origin: &str, publishable: &str) -> Result<Self> {
        let origin = url::Url::parse(origin)?;
        ensure!(
            origin.scheme() == "https"
                && origin.host().is_some()
                && origin.username().is_empty()
                && origin.password().is_none()
                && origin.query().is_none()
                && origin.fragment().is_none()
                && origin.path() == "/",
            "The mail broker must use a fixed HTTPS origin."
        );
        ensure!(
            publishable.starts_with("sb_publishable_") && graphic(publishable, 512),
            "A Supabase publishable key is required."
        );
        Ok(Self(Arc::new(Inner {
            url: origin.join("functions/v1/mail-api")?.to_string(),
            publishable: publishable.into(),
            http: ureq::AgentBuilder::new().redirects(0).build(),
            session: Mutex::new(Session::default()),
        })))
    }

    /// Use the current Nimbra bearer and call with `None` immediately on sign-out. Rotation
    /// clears cached provider access as well, so switching Nimbra accounts cannot reuse it.
    pub fn set_session(&self, bearer: Option<String>) -> Result<()> {
        let bearer = bearer.map(Zeroizing::new);
        ensure!(
            bearer.as_ref().is_none_or(|value| graphic(value, 8192)),
            "Invalid Nimbra session."
        );
        let mut state = locked(&self.0.session);
        if state.bearer != bearer {
            state.generation = state.generation.wrapping_add(1);
            state.bearer = bearer;
            state.tokens.clear();
            state.refused.clear();
            if state.bearer.is_none() {
                state.allowed.clear();
                state.suppressed.clear();
            }
        }
        Ok(())
    }

    pub fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Blocking. No provider token is requested while listing accounts.
    pub fn list(&self) -> Result<Vec<Mailbox>> {
        self.fetch_list(None)
    }

    pub fn list_for_user(&self, user: &str) -> Result<Vec<Mailbox>> {
        self.fetch_list(Some(user))
    }

    fn fetch_list(&self, user: Option<&str>) -> Result<Vec<Mailbox>> {
        #[derive(Deserialize)]
        struct List {
            user_id: String,
            mailboxes: Vec<Mailbox>,
        }
        let (bearer, generation) = self
            .bearer()
            .ok_or_else(|| anyhow!("Sign in to restore your mailboxes."))?;
        let result: List = self.call(
            &bearer,
            json!({ "action": "mailboxes.list" }),
            Duration::from_secs(12),
        )?;
        ensure!(
            user.is_none_or(|user| user == result.user_id),
            "The authenticated Nimbra profile changed."
        );
        for mailbox in &result.mailboxes {
            mailbox.account()?;
        }
        let mut state = locked(&self.0.session);
        ensure!(
            state.generation == generation,
            "The Nimbra session changed."
        );
        state.allowed = result
            .mailboxes
            .iter()
            .filter(|mailbox| !state.suppressed.contains(&mailbox.id))
            .map(|mailbox| mailbox.id.clone())
            .collect();
        let Session {
            allowed,
            tokens,
            refused,
            ..
        } = &mut *state;
        tokens.retain(|(id, _), _| allowed.contains(id));
        refused.retain(|(id, _)| allowed.contains(id));
        Ok(result.mailboxes)
    }

    /// Invalidate existing sources too, including a provider request already in flight.
    pub fn suppress(&self, id: &str) {
        let mut state = locked(&self.0.session);
        state.suppressed.insert(id.to_owned());
        state.allowed.remove(id);
        state.tokens.retain(|(mailbox, _), _| mailbox != id);
        state.refused.retain(|(mailbox, _)| mailbox != id);
    }

    pub fn connection(&self, mailbox: &Mailbox, local_id: &str) -> Result<Arc<mail::Client>> {
        ensure!(mail::is_account_id(local_id), "Invalid local mailbox ID.");
        let mut account = mailbox.account()?;
        account.id = local_id.to_owned();
        let source = Arc::new(Source {
            session: self.clone(),
            id: mailbox.id.clone(),
            local_id: account.id.clone(),
        });
        let client = broker::connection(&account, source)
            .ok_or_else(|| anyhow!("Unknown linked mailbox provider."))?;
        Ok(client)
    }

    fn bearer(&self) -> Option<(Zeroizing<String>, u64)> {
        let state = locked(&self.0.session);
        Some((state.bearer.as_ref()?.clone(), state.generation))
    }

    fn call<T: serde::de::DeserializeOwned>(
        &self,
        bearer: &str,
        data: Value,
        timeout: Duration,
    ) -> Result<T> {
        let response =
            self.0
                .http
                .post(&self.0.url)
                .timeout(timeout.min(Duration::from_secs(12)))
                .set("apikey", &self.0.publishable)
                .set("Authorization", &format!("Bearer {bearer}"))
                .send_json(data)
                .map_err(|error| match error {
                    ureq::Error::Status(401 | 404 | 409, _) => anyhow!(SessionUnavailable),
                    _ => anyhow!(mail::Offline)
                        .context("The mail authorization service is unavailable."),
                })?;
        let mut body = Vec::new();
        response
            .into_reader()
            .take(262_145)
            .read_to_end(&mut body)
            .map_err(|_| anyhow!(mail::Offline))?;
        ensure!(
            body.len() <= 262_144,
            "The mail authorization reply is too large."
        );
        serde_json::from_slice(&body)
            .map_err(|_| anyhow!("The mail authorization reply is invalid."))
    }
}

#[derive(Debug)]
struct SessionUnavailable;
impl std::fmt::Display for SessionUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sign in to restore your mailboxes.")
    }
}
impl std::error::Error for SessionUnavailable {}

impl Mailbox {
    pub fn account(&self) -> Result<AccountRef> {
        broker::account(
            broker::local_id(&self.id)?,
            self.email.clone(),
            &self.provider,
        )
    }
}

struct Source {
    session: BrokerSession,
    id: String,
    local_id: String,
}

impl broker::AccessSource for Source {
    fn access(&self, audience: broker::Audience, timeout: Duration) -> Result<String> {
        let audience = match audience {
            broker::Audience::Mail => "mail",
            broker::Audience::Profile => "profile",
        };
        let key = (self.id.clone(), audience);
        let signed_out = || mail::SignedOut {
            account: self.local_id.clone(),
        };
        let (bearer, generation, force) = {
            let state = locked(&self.session.0.session);
            if !state.allowed.contains(&self.id) {
                return Err(signed_out().into());
            }
            let bearer = state.bearer.as_ref().ok_or_else(signed_out)?;
            let force = state.refused.contains(&key);
            if !force
                && let Some(access) = state.tokens.get(&key)
                && access.expires_at > now_ms()?.saturating_add(60_000)
            {
                return Ok(access.token.to_string());
            }
            (bearer.clone(), state.generation, force)
        };
        let reply: AccessReply = self.session.call(&bearer, json!({
            "action": "mailboxes.access", "id": self.id, "audience": audience, "force": force,
        }), timeout).map_err(|error| if error.is::<SessionUnavailable>() { anyhow!(signed_out()) } else { error })?;
        let reply = Access {
            token: Zeroizing::new(reply.access_token),
            expires_at: reply.expires_at,
        };
        let now = now_ms()?;
        ensure!(
            graphic(&reply.token, 16_384)
                && reply.expires_at > now
                && reply.expires_at <= now.saturating_add(7_260_000),
            "The mail access token is invalid."
        );
        let mut state = locked(&self.session.0.session);
        if state.generation != generation || !state.allowed.contains(&self.id) {
            return Err(signed_out().into());
        }
        let value = reply.token.to_string();
        state.tokens.insert(key.clone(), reply);
        state.refused.remove(&key);
        Ok(value)
    }

    fn invalidate(&self, refused: &str) {
        let mut state = locked(&self.session.0.session);
        for kind in ["mail", "profile"] {
            let key = (self.id.clone(), kind);
            if state
                .tokens
                .get(&key)
                .is_some_and(|access| access.token.as_str() == refused)
            {
                state.tokens.remove(&key);
                state.refused.insert(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nimbra_core::broker::AccessSource;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::sync::mpsc;

    #[test]
    fn a_session_change_revokes_cached_access_for_existing_connections() -> Result<()> {
        let session = BrokerSession::new("https://example.com", "sb_publishable_fixture")?;
        session.set_session(Some("fixture-user-one".into()))?;
        let source = Source {
            session: session.clone(),
            id: "linked-one".into(),
            local_id: "abcdef".into(),
        };
        locked(&session.0.session).allowed.insert(source.id.clone());
        locked(&session.0.session).tokens.insert(
            (source.id.clone(), "mail"),
            Access {
                token: Zeroizing::new("fixture-access".into()),
                expires_at: now_ms()? + 120_000,
            },
        );
        assert_eq!(
            source.access(broker::Audience::Mail, Duration::from_secs(1))?,
            "fixture-access"
        );
        session.set_session(None)?;
        assert!(
            source
                .access(broker::Audience::Mail, Duration::from_secs(1))
                .unwrap_err()
                .is::<mail::SignedOut>()
        );
        assert!(locked(&session.0.session).tokens.is_empty());
        Ok(())
    }

    #[test]
    fn a_delayed_broker_reply_cannot_restore_tokens_after_logout() -> Result<()> {
        delayed_reply(false)
    }

    #[test]
    fn a_delayed_broker_reply_cannot_restore_tokens_after_local_removal() -> Result<()> {
        delayed_reply(true)
    }

    fn delayed_reply(remove_locally: bool) -> Result<()> {
        // Loopback fixture returns access only after the client invalidates the source.
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = BrokerSession(Arc::new(Inner {
            url: format!("http://{}/mail-api", listener.local_addr()?),
            publishable: "sb_publishable_fixture".into(),
            http: ureq::AgentBuilder::new().redirects(0).build(),
            session: Mutex::new(Session::default()),
        }));
        session.set_session(Some("fixture-user-one".into()))?;
        let source = Source {
            session: session.clone(),
            id: "linked-one".into(),
            local_id: "abcdef".into(),
        };
        locked(&session.0.session).allowed.insert(source.id.clone());
        let (seen_tx, seen) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let server = std::thread::spawn(move || -> Result<()> {
            let (socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            let mut reader = BufReader::new(socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line)?, 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = size.trim().parse()?;
                }
            }
            reader.read_exact(&mut vec![0; length])?;
            seen_tx.send(())?;
            release_rx.recv_timeout(Duration::from_secs(3))?;
            let body =
                json!({ "access_token": "fixture-delayed", "expires_at": now_ms()? + 120_000 });
            write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.to_string().len()
            )?;
            Ok(())
        });
        let pending = std::thread::spawn(move || {
            source.access(broker::Audience::Mail, Duration::from_secs(5))
        });
        seen.recv_timeout(Duration::from_secs(3))?;
        if remove_locally {
            session.suppress("linked-one");
        } else {
            session.set_session(None)?;
        }
        release.send(())?;
        server.join().unwrap()?;
        assert!(pending.join().unwrap().unwrap_err().is::<mail::SignedOut>());
        assert!(locked(&session.0.session).tokens.is_empty());
        Ok(())
    }
}
