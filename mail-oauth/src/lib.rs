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
    /// Profile- and provider-scoped identity, present on brokers that support relinking.
    pub identity: Option<String>,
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
    allowed: HashSet<String>,
    suppressed: HashSet<String>,
}

/// A list verified by the broker, waiting for the host's session/operation check.
pub struct VerifiedMailboxes {
    session: BrokerSession,
    generation: u64,
    mailboxes: Vec<Mailbox>,
}

#[derive(Deserialize)]
struct AccessReply {
    access_token: String,
    expires_at: u64,
}

#[derive(Clone, PartialEq)]
struct Access {
    rejected: bool,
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
    /// expires cached access. Sign-out clears all provider token identities.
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
            if state.bearer.is_some() {
                // In-flight provider calls may still reject a token issued before renewal.
                for access in state.tokens.values_mut() {
                    access.expires_at = 0;
                }
            } else {
                state.tokens.clear();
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
        self.fetch_list(None)?.activate()
    }

    pub fn list_for_user(&self, user: &str) -> Result<Vec<Mailbox>> {
        self.read_for_user(user)?.activate()
    }

    pub fn read_for_user(&self, user: &str) -> Result<VerifiedMailboxes> {
        self.fetch_list(Some(user))
    }

    fn fetch_list(&self, user: Option<&str>) -> Result<VerifiedMailboxes> {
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
        Ok(VerifiedMailboxes {
            session: self.clone(),
            generation,
            mailboxes: result.mailboxes,
        })
    }

    /// Invalidate existing sources too, including a provider request already in flight.
    pub fn suppress(&self, id: &str) {
        let mut state = locked(&self.0.session);
        state.suppressed.insert(id.to_owned());
        state.allowed.remove(id);
        state.tokens.retain(|(mailbox, _), _| mailbox != id);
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

impl VerifiedMailboxes {
    pub fn activate(self) -> Result<Vec<Mailbox>> {
        let mut state = locked(&self.session.0.session);
        ensure!(
            state.generation == self.generation,
            "The Nimbra session changed."
        );
        state.allowed = self
            .mailboxes
            .iter()
            .filter(|mailbox| !state.suppressed.contains(&mailbox.id))
            .map(|mailbox| mailbox.id.clone())
            .collect();
        let Session {
            allowed, tokens, ..
        } = &mut *state;
        tokens.retain(|(id, _), _| allowed.contains(id));
        Ok(self.mailboxes)
    }
}

impl Mailbox {
    pub fn provider_identity(&self) -> Option<&str> {
        self.identity.as_deref().filter(|id| {
            id.len() == 43
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        })
    }

    pub fn same_provider_identity(&self, other: &Self) -> bool {
        self.provider == other.provider
            && self
                .provider_identity()
                .is_some_and(|id| Some(id) == other.provider_identity())
    }

    pub fn account(&self) -> Result<AccountRef> {
        broker::account(
            broker::local_id(&self.id)?,
            self.email.clone(),
            &self.provider,
        )
    }
}

#[derive(Debug)]
struct DeniedGrant(String);

impl std::fmt::Display for DeniedGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The workspace mailbox requires authorization.")
    }
}

pub fn denied_grant(error: &anyhow::Error) -> Option<&str> {
    error
        .downcast_ref::<DeniedGrant>()
        .map(|grant| grant.0.as_str())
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
        let signed_out = || {
            anyhow!(mail::SignedOut {
                account: self.local_id.clone()
            })
            .context(DeniedGrant(self.id.clone()))
        };
        let (bearer, generation, previous) = {
            let state = locked(&self.session.0.session);
            if !state.allowed.contains(&self.id) {
                return Err(signed_out());
            }
            let bearer = state.bearer.as_ref().ok_or_else(signed_out)?;
            let previous = state.tokens.get(&key);
            if let Some(access) = previous
                && !access.rejected
                && access.expires_at > now_ms()?.saturating_add(60_000)
            {
                return Ok(access.token.to_string());
            }
            (bearer.clone(), state.generation, previous.cloned())
        };
        let force = previous.as_ref().is_some_and(|access| access.rejected);
        let reply: AccessReply = self.session.call(&bearer, json!({
            "action": "mailboxes.access", "id": self.id, "audience": audience, "force": force,
        }), timeout).map_err(|error| if error.is::<SessionUnavailable>() { signed_out() } else { error })?;
        let reply = Access {
            rejected: false,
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
            return Err(signed_out());
        }
        let current = state.tokens.get(&key);
        if current != previous.as_ref() {
            // Another request refreshed or rejected this audience while the broker was replying.
            return current
                .filter(|access| !access.rejected && access.expires_at > now)
                .map(|access| access.token.to_string())
                .ok_or_else(|| anyhow!(mail::Offline));
        }
        if previous.is_some_and(|access| access.rejected && access.token == reply.token) {
            return Err(
                anyhow!(mail::Offline).context("The broker returned a rejected mail access token.")
            );
        }
        let value = reply.token.to_string();
        state.tokens.insert(key, reply);
        Ok(value)
    }

    fn invalidate(&self, refused: &str) {
        let mut state = locked(&self.session.0.session);
        for kind in ["mail", "profile"] {
            let key = (self.id.clone(), kind);
            if let Some(access) = state.tokens.get_mut(&key)
                && access.token.as_str() == refused
            {
                access.rejected = true;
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
    fn verified_mailbox_lists_change_permissions_only_on_current_session_activation() -> Result<()>
    {
        let session = BrokerSession::new("https://fixture.invalid", "sb_publishable_fixture")?;
        session.set_session(Some("fixture-one".into()))?;
        let snapshot = |id: &str| VerifiedMailboxes {
            session: session.clone(),
            generation: locked(&session.0.session).generation,
            mailboxes: vec![Mailbox {
                id: id.into(),
                provider: "google".into(),
                email: "test@example.invalid".into(),
                identity: None,
            }],
        };
        snapshot("old").activate()?;
        let discarded = snapshot("old");
        let replacement = snapshot("new");
        assert!(locked(&session.0.session).allowed.contains("old"));
        replacement.activate()?;
        drop(discarded); // Obsolete list rejected by the host epoch check.
        assert_eq!(
            locked(&session.0.session).allowed,
            HashSet::from(["new".into()])
        );
        let late = snapshot("new");
        session.set_session(None)?;
        assert!(late.activate().is_err());
        assert!(locked(&session.0.session).allowed.is_empty());
        Ok(())
    }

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
                rejected: false,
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

    fn loopback_source() -> Result<(TcpListener, Source)> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = BrokerSession(Arc::new(Inner {
            url: format!("http://{}/mail-api", listener.local_addr()?),
            publishable: "sb_publishable_fixture".into(),
            http: ureq::AgentBuilder::new().redirects(0).build(),
            session: Mutex::new(Session::default()),
        }));
        session.set_session(Some("fixture-user-one".into()))?;
        let source = Source {
            session,
            id: "linked-one".into(),
            local_id: "abcdef".into(),
        };
        locked(&source.session.0.session)
            .allowed
            .insert(source.id.clone());
        Ok((listener, source))
    }

    fn broker_request(listener: &TcpListener) -> Result<(std::net::TcpStream, Value)> {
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
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        Ok((reader.into_inner(), serde_json::from_slice(&body)?))
    }

    fn broker_reply(mut socket: std::net::TcpStream, token: &str) -> Result<()> {
        let body = json!({ "access_token": token, "expires_at": now_ms()? + 120_000 }).to_string();
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )?;
        Ok(())
    }

    #[test]
    fn only_a_distinct_token_clears_the_refusal_for_its_audience() -> Result<()> {
        use broker::Audience::{Mail, Profile};
        let (listener, source) = loopback_source()?;
        let server = std::thread::spawn(move || -> Result<()> {
            for (audience, force, token) in [
                ("mail", false, Some("mail-one")),
                ("profile", false, Some("profile-one")),
                ("mail", true, None),
                ("mail", true, Some("mail-one")),
                ("mail", true, Some("mail-two")),
            ] {
                let (mut socket, request) = broker_request(&listener)?;
                assert_eq!(
                    request,
                    json!({"action":"mailboxes.access","id":"linked-one","audience":audience,"force":force})
                );
                match token {
                    Some(token) => broker_reply(socket, token)?,
                    None => write!(
                        socket,
                        "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )?,
                }
            }
            Ok(())
        });
        let access = |audience| source.access(audience, Duration::from_secs(3));
        assert_eq!(access(Mail)?, "mail-one");
        source.invalidate("mail-one");
        assert_eq!(access(Profile)?, "profile-one");
        assert!(access(Mail).unwrap_err().is::<mail::Offline>());
        assert!(access(Mail).unwrap_err().is::<mail::Offline>());
        assert_eq!(access(Profile)?, "profile-one");
        source.session.set_session(Some("fixture-renewed".into()))?;
        assert_eq!(access(Mail)?, "mail-two");
        source.invalidate("mail-one");
        assert_eq!(access(Mail)?, "mail-two");
        server.join().unwrap()
    }

    #[test]
    fn renewal_keeps_the_identity_of_a_token_still_at_the_provider() -> Result<()> {
        use broker::Audience::Mail;
        let (listener, source) = loopback_source()?;
        let (seen_tx, seen) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let timeout = Duration::from_secs(3);
        let server = std::thread::spawn(move || -> Result<()> {
            let (initial, _) = broker_request(&listener)?;
            broker_reply(initial, "before-renewal")?;
            let (pending, request) = broker_request(&listener)?;
            assert_eq!(request["force"], false);
            seen_tx.send(())?;
            release_rx.recv_timeout(timeout)?;
            broker_reply(pending, "before-renewal")?;
            for token in ["before-renewal", "replacement"] {
                let (retry, request) = broker_request(&listener)?;
                assert_eq!(request["force"], true);
                broker_reply(retry, token)?;
            }
            Ok(())
        });

        let issued = source.access(Mail, timeout)?;
        source.session.set_session(Some("renewed-bearer".into()))?;
        std::thread::scope(|scope| -> Result<()> {
            let pending = scope.spawn(|| source.access(Mail, timeout));
            seen.recv_timeout(timeout)?;
            source.invalidate(&issued);
            release.send(())?;
            assert!(pending.join().unwrap().unwrap_err().is::<mail::Offline>());
            Ok(())
        })?;
        assert!(
            source
                .access(Mail, timeout)
                .unwrap_err()
                .is::<mail::Offline>()
        );
        assert_eq!(source.access(Mail, timeout)?, "replacement");
        server.join().unwrap()
    }

    #[test]
    fn a_late_forced_reply_cannot_replace_the_new_token() -> Result<()> {
        use broker::Audience::Mail;
        let (listener, source) = loopback_source()?;
        let (seen_tx, seen) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let server = std::thread::spawn(move || -> Result<()> {
            let (initial, _) = broker_request(&listener)?;
            broker_reply(initial, "mail-one")?;
            let (late, r) = broker_request(&listener)?;
            assert_eq!(r["force"], true);
            seen_tx.send(())?;
            let (fresh, r) = broker_request(&listener)?;
            assert_eq!(r["force"], true);
            broker_reply(fresh, "mail-two")?;
            release_rx.recv_timeout(Duration::from_secs(3))?;
            broker_reply(late, "mail-one")
        });
        let timeout = Duration::from_secs(3);
        assert_eq!(source.access(Mail, timeout)?, "mail-one");
        source.invalidate("mail-one");
        std::thread::scope(|scope| -> Result<()> {
            let late = scope.spawn(|| source.access(Mail, timeout));
            seen.recv_timeout(timeout)?;
            assert_eq!(source.access(Mail, timeout)?, "mail-two");
            release.send(())?;
            assert_eq!(late.join().unwrap()?, "mail-two");
            Ok(())
        })?;
        server.join().unwrap()?;
        assert_eq!(source.access(Mail, timeout)?, "mail-two");
        Ok(())
    }

    fn delayed_reply(remove_locally: bool) -> Result<()> {
        // Loopback fixture returns access only after the client invalidates the source.
        let (listener, source) = loopback_source()?;
        let session = source.session.clone();
        let (seen_tx, seen) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let server = std::thread::spawn(move || -> Result<()> {
            let (socket, _) = broker_request(&listener)?;
            seen_tx.send(())?;
            release_rx.recv_timeout(Duration::from_secs(3))?;
            broker_reply(socket, "fixture-delayed")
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
