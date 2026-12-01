//! The native workspace calendar authority and its read-only service client.

use std::io::Read as _;
use std::time::Instant;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Days, NaiveDate, SecondsFormat, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::access::{Grants, ScopeGrant, ScopeReview};
use super::protocol::{Command, EventDraft, EventProposal, EventSearch};

pub(crate) const DENIED: &str =
    "Approve calendar access for this assistant in Nimbra's Account and calendars workspace.";
pub(crate) const CHANGED: &str =
    "The event or its version changed. Read the current event before preparing another proposal.";
const SIGN_IN: &str = "Open Account and calendars and sign in or refresh the workspace session.";
const UNAVAILABLE: &str = "Nimbra could not read this calendar.";
const MAX_RESPONSE: u64 = 4_000_000;
const PAGE_LIMIT: usize = 30;

type Result<T> = std::result::Result<T, &'static str>;

pub(crate) type CalendarAccess = Grants<Scope, Proposal>;
pub(crate) type CalendarGrant = ScopeGrant<Scope>;
pub(crate) type CalendarReview = ScopeReview<Scope, Proposal>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Identity {
    pub(crate) user: String,
    session: String,
}

struct Auth {
    identity: Identity,
    jwt: String,
}

#[derive(Deserialize)]
struct StoredSession {
    access_token: String,
    user: User,
}

#[derive(Deserialize)]
struct User {
    id: String,
    #[serde(default)]
    email: String,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    session_id: String,
    iss: String,
    exp: i64,
}

fn session(raw: &str, issuer: &str, now: i64) -> Result<Auth> {
    let StoredSession {
        access_token: jwt,
        user,
    } = serde_json::from_str(raw).map_err(|_| SIGN_IN)?;
    let mut segments = jwt.split('.');
    let header = segments.next().ok_or(SIGN_IN)?;
    let payload = segments.next().ok_or(SIGN_IN)?;
    let signature = segments.next().ok_or(SIGN_IN)?;
    if jwt.len() > 8192
        || segments.next().is_some()
        || ![header, payload, signature].into_iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        return Err(SIGN_IN);
    }
    let payload = URL_SAFE_NO_PAD.decode(payload).map_err(|_| SIGN_IN)?;
    let claims: Claims = serde_json::from_slice(&payload).map_err(|_| SIGN_IN)?;
    if claims.sub != user.id
        || !uuid(&claims.sub)
        || !uuid(&claims.session_id)
        || claims.iss != issuer
        || claims.exp <= now.saturating_add(5)
    {
        return Err(SIGN_IN);
    }
    // Local claims fence off stale/replaced workspace sessions. The service verifies the JWT.
    Ok(Auth {
        identity: Identity {
            user: claims.sub,
            session: claims.session_id,
        },
        jwt,
    })
}

fn uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, ch)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_hexdigit()
            }
        })
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Target {
    account_id: String,
    calendar_id: String,
}

impl Target {
    fn valid(&self) -> bool {
        uuid(&self.account_id) && bounded(&self.calendar_id, 2400) && !self.calendar_id.is_empty()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) identity: Identity,
    pub(crate) target: Target,
    pub(crate) account_label: String,
    pub(crate) calendar_label: String,
    pub(crate) user_label: String,
    writable: bool,
    whole_seconds: bool,
}

#[derive(Deserialize)]
struct AccountRow {
    id: String,
    label: String,
    provider: String,
}

#[derive(Deserialize)]
struct CalendarRow {
    id: String,
    name: String,
    writable: bool,
}

#[derive(Deserialize)]
struct Listing<T> {
    items: Vec<T>,
    #[serde(default)]
    warnings: Vec<String>,
}

#[derive(Deserialize)]
struct EventResult {
    event: Event,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    id: String,
    version: Option<String>,
    read_only: Option<String>,
    #[serde(flatten)]
    draft: EventDraftFields,
}

impl Event {
    fn for_reply(mut self) -> Self {
        fn cap(text: &mut String, length: usize) {
            text.truncate(text.floor_char_boundary(length));
        }
        cap(&mut self.draft.title, 1024);
        cap(&mut self.draft.location, 1024);
        if let Some(reason) = &mut self.read_only {
            cap(reason, 512);
        }
        self
    }
}

// The service can add metadata. Accept it while returning just the known event fields.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventDraftFields {
    title: String,
    location: String,
    all_day: bool,
    start: String,
    end: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Proposal {
    pub(crate) id: String,
    #[serde(flatten)]
    target: Target,
    pub(crate) action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    event_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event: Option<EventDraft>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Range {
    start: String,
    end: String,
    start_date: String,
    end_date: String,
}

impl Range {
    fn parse(from: &str, to: &str) -> Result<Self> {
        const INVALID: &str = "Use an increasing RFC 3339 interval of at most 92 days.";
        let from = DateTime::parse_from_rfc3339(from).map_err(|_| INVALID)?;
        let to = DateTime::parse_from_rfc3339(to).map_err(|_| INVALID)?;
        if to <= from || (to - from) > chrono::Duration::days(92) {
            return Err(INVALID);
        }
        let start = utc(from);
        let end = utc(to);
        if start.len() != 24 || end.len() != 24 || start >= end {
            return Err(INVALID);
        }
        let start_date = from.date_naive();
        let same_or_previous = to.date_naive() <= start_date;
        let local_midnight = to.time() == chrono::NaiveTime::MIN;
        let end_date = if same_or_previous {
            start_date.checked_add_days(Days::new(1)).ok_or(INVALID)?
        } else if local_midnight {
            to.date_naive()
        } else {
            to.date_naive()
                .checked_add_days(Days::new(1))
                .ok_or(INVALID)?
        };
        // The API requires date bounds within one day of the corresponding instants.
        let near = |date: NaiveDate, instant: DateTime<_>| {
            let at = date
                .and_hms_opt(0, 0, 0)
                .expect("midnight is valid")
                .and_utc();
            (at - instant.with_timezone(&Utc)).num_milliseconds().abs() < 86_400_000
        };
        let (start_date, end_date) = if near(start_date, from) && near(end_date, to) {
            (start_date, end_date)
        } else {
            let from = from.with_timezone(&Utc);
            let to = to.with_timezone(&Utc);
            let end_date = if to.time() == chrono::NaiveTime::MIN {
                to.date_naive()
            } else {
                to.date_naive()
                    .checked_add_days(Days::new(1))
                    .ok_or(INVALID)?
            };
            (from.date_naive(), end_date)
        };
        Ok(Self {
            start,
            end,
            start_date: start_date.to_string(),
            end_date: end_date.to_string(),
        })
    }
}

fn utc(value: DateTime<chrono::FixedOffset>) -> String {
    value
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn bounded(value: &str, max: usize) -> bool {
    value.encode_utf16().count() <= max && !value.chars().any(char::is_control)
}

fn required_id(value: &str) -> Result<()> {
    if bounded(value, 2400) && !value.trim().is_empty() {
        Ok(())
    } else {
        Err("Use an event ID returned by the calendar tools.")
    }
}

fn valid_version(value: &str) -> bool {
    let value = value.strip_prefix("W/").unwrap_or(value);
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .is_some_and(|inner| {
            (1..=768).contains(&inner.len())
                && inner
                    .bytes()
                    .all(|b| b == b'!' || (b'#'..=b'~').contains(&b))
        })
}

fn draft(mut event: EventDraft, whole_seconds: bool) -> Result<EventDraft> {
    const INVALID: &str = "Enter a title, an optional location, and increasing event times. All-day end dates are exclusive.";
    event.title = event.title.trim().into();
    if event.title.is_empty() || !bounded(&event.title, 255) || !bounded(&event.location, 500) {
        return Err(INVALID);
    }
    if event.all_day {
        let start = NaiveDate::parse_from_str(&event.start, "%Y-%m-%d").map_err(|_| INVALID)?;
        let end = NaiveDate::parse_from_str(&event.end, "%Y-%m-%d").map_err(|_| INVALID)?;
        if event.start.len() != 10
            || event.end.len() != 10
            || start.to_string() != event.start
            || end.to_string() != event.end
            || end <= start
        {
            return Err(INVALID);
        }
    } else {
        let start = DateTime::parse_from_rfc3339(&event.start).map_err(|_| INVALID)?;
        let end = DateTime::parse_from_rfc3339(&event.end).map_err(|_| INVALID)?;
        if [start, end].into_iter().any(|time| {
            let nanos = time.timestamp_subsec_nanos();
            nanos >= 1_000_000_000
                || nanos
                    % (if whole_seconds {
                        1_000_000_000
                    } else {
                        1_000_000
                    })
                    != 0
        }) {
            return Err(
                "Use whole seconds for CalDAV and at most milliseconds for other calendars.",
            );
        }
        event.start = utc(start);
        event.end = utc(end);
        if event.start.len() != 24 || event.end.len() != 24 || event.end <= event.start {
            return Err(INVALID);
        }
    }
    Ok(event)
}

pub(crate) struct Client {
    project: String,
    key: &'static str,
    http: ureq::Agent,
}

impl Client {
    pub(crate) fn from_build() -> Result<Self> {
        let url = option_env!("NIMBRA_SUPABASE_URL").unwrap_or_default();
        let key = option_env!("NIMBRA_SUPABASE_PUBLISHABLE_KEY").unwrap_or_default();
        let parsed =
            url::Url::parse(url).map_err(|_| "Nimbra's calendar service is not configured.")?;
        if parsed.scheme() != "https"
            || parsed.origin().ascii_serialization() != url
            || parsed.port().is_some()
            || !key.starts_with("sb_publishable_")
        {
            return Err("Nimbra's calendar service is not configured.");
        }
        Ok(Self {
            project: url.to_owned(),
            key,
            http: ureq::AgentBuilder::new()
                .redirects(0)
                .timeout(std::time::Duration::from_secs(8))
                .build(),
        })
    }

    fn auth(&self) -> Result<Auth> {
        let store = crate::store::Store::open_shared(&crate::app::workspace_store_name())
            .map_err(|_| SIGN_IN)?;
        let raw: String = store.load("nimbra-auth").ok_or(SIGN_IN)?;
        session(
            &raw,
            &format!("{}/auth/v1", self.project),
            Utc::now().timestamp(),
        )
    }

    pub(crate) fn identity(&self) -> Result<Identity> {
        Ok(self.auth()?.identity)
    }

    fn authorized(&self, identity: &Identity) -> Result<Auth> {
        let token = self.auth()?;
        if &token.identity != identity {
            return Err(DENIED);
        }
        Ok(token)
    }

    fn request<T: DeserializeOwned>(
        &self,
        auth: &Auth,
        target: &Target,
        action: Read<'_>,
    ) -> Result<T> {
        let response = self
            .http
            .post(&format!("{}/functions/v1/calendar-api/read", self.project))
            .set("apikey", self.key)
            .set("Authorization", &format!("Bearer {}", auth.jwt))
            .send_json(action.body(target))
            .map_err(|error| match error {
                ureq::Error::Status(401, _) => SIGN_IN,
                _ => UNAVAILABLE,
            })?;
        decode(response)
    }

    pub(crate) fn authorize(&self, user: &str, target: Target) -> Result<Scope> {
        if !target.valid() {
            return Err("Select a connected calendar before approving access.");
        }
        let auth = self.auth()?;
        if auth.identity.user != user {
            return Err(DENIED);
        }
        let response = self
            .http
            .get(&format!("{}/auth/v1/user", self.project))
            .set("apikey", self.key)
            .set("Authorization", &format!("Bearer {}", auth.jwt))
            .call()
            .map_err(|_| SIGN_IN)?;
        let verified: User = decode(response)?;
        if verified.id != auth.identity.user {
            return Err(DENIED);
        }
        let accounts: Listing<AccountRow> = self.request(&auth, &target, Read::Accounts)?;
        let account = accounts
            .items
            .into_iter()
            .find(|row| row.id == target.account_id)
            .ok_or(DENIED)?;
        let calendars: Listing<CalendarRow> = self.request(&auth, &target, Read::Calendars)?;
        let calendar = calendars
            .items
            .into_iter()
            .find(|row| row.id == target.calendar_id)
            .ok_or(DENIED)?;
        self.authorized(&auth.identity)?;
        Ok(Scope {
            target,
            identity: auth.identity,
            account_label: display_label(account.label),
            calendar_label: display_label(calendar.name),
            user_label: display_label(if verified.email.is_empty() {
                verified.id
            } else {
                verified.email
            }),
            writable: calendar.writable,
            whole_seconds: account.provider == "caldav",
        })
    }

    pub(crate) fn run(&self, scope: &Scope, command: Command) -> Result<Completed> {
        let auth = self.authorized(&scope.identity)?;
        let result = match command {
            Command::SearchEvents(search) => Completed::Data(self.search(&auth, scope, search)?),
            Command::ReadEvent(read) => {
                let range = match (read.from.as_deref(), read.to.as_deref()) {
                    (None, None) => None,
                    (Some(from), Some(to)) => Some(Range::parse(from, to)?),
                    _ => {
                        return Err(
                            "Provide both from and to when reading an occurrence from a search.",
                        );
                    }
                };
                let event = self.event(&auth, scope, &read.event_id, range.as_ref())?;
                Completed::Data(json!({"event": event.for_reply()}))
            }
            Command::PrepareEvent(proposal) => {
                Completed::Proposal(self.prepare(&auth, scope, proposal)?)
            }
            _ => return Err("Unsupported calendar tool."),
        };
        self.authorized(&scope.identity)?;
        Ok(result)
    }

    fn search(&self, auth: &Auth, scope: &Scope, search: EventSearch) -> Result<Value> {
        let range = Range::parse(&search.from, &search.to)?;
        if !bounded(&search.query, 256) {
            return Err("Use a search query of up to 256 characters.");
        }
        let results: Listing<Event> = self.request(auth, &scope.target, Read::Events(&range))?;
        let query = search.query.trim().to_lowercase();
        let mut matched = results.items.into_iter().filter(|event| {
            required_id(&event.id).is_ok()
                && (query.is_empty()
                    || event.draft.title.to_lowercase().contains(&query)
                    || event.draft.location.to_lowercase().contains(&query))
        });
        let items: Vec<_> = matched
            .by_ref()
            .take(PAGE_LIMIT)
            .map(Event::for_reply)
            .collect();
        Ok(json!({
            "items": items, "has_more": matched.next().is_some(),
            "incomplete": !results.warnings.is_empty(),
            "from": search.from, "to": search.to
        }))
    }

    fn event(&self, auth: &Auth, scope: &Scope, id: &str, range: Option<&Range>) -> Result<Event> {
        required_id(id)?;
        let EventResult { event } = self.request(auth, &scope.target, Read::Event { id, range })?;
        if event.id != id {
            return Err(UNAVAILABLE);
        }
        Ok(event)
    }

    fn prepare(&self, auth: &Auth, scope: &Scope, input: EventProposal) -> Result<Proposal> {
        if !scope.writable {
            return Err("The approved calendar is read-only.");
        }
        let original = |id: &str, version: &str| {
            if !valid_version(version) {
                return Err(CHANGED);
            }
            let event = self.event(auth, scope, id, None)?;
            if event.version.as_deref() != Some(version) {
                return Err(CHANGED);
            }
            if event.read_only.is_some() {
                return Err("This event is read-only.");
            }
            Ok(event)
        };
        let (action, original, event) = match input {
            EventProposal::Create { event } => {
                ("create", None, Some(draft(event, scope.whole_seconds)?))
            }
            EventProposal::Update {
                event_id,
                version,
                event,
            } => (
                "update",
                Some(original(&event_id, &version)?),
                Some(draft(event, scope.whole_seconds)?),
            ),
            EventProposal::Delete { event_id, version } => {
                ("delete", Some(original(&event_id, &version)?), None)
            }
        };
        let id = proposal_id()?;
        let (event_id, version) =
            original.map_or((None, None), |event| (Some(event.id), event.version));
        Ok(Proposal {
            request_id: (action == "create").then(|| id.clone()),
            id,
            target: scope.target.clone(),
            action,
            event_id,
            version,
            event,
        })
    }

    pub(crate) fn verify_review(&self, scope: &Scope, proposal: &Proposal) -> Result<()> {
        if proposal.target != scope.target {
            return Err(DENIED);
        }
        let auth = self.authorized(&scope.identity)?;
        let calendars: Listing<CalendarRow> =
            self.request(&auth, &scope.target, Read::Calendars)?;
        if !calendars
            .items
            .into_iter()
            .any(|entry| entry.id == scope.target.calendar_id && entry.writable)
        {
            return Err("This calendar is unavailable for editing.");
        }
        self.authorized(&scope.identity)?;
        Ok(())
    }
}

fn proposal_id() -> Result<String> {
    let mut random = [0; 16];
    getrandom::getrandom(&mut random).map_err(|_| "The proposal could not be staged.")?;
    random[6] = 0x40 | (random[6] & 0x0f);
    random[8] = 0x80 | (random[8] & 0x3f);
    let hex: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

pub(crate) fn identity_from_storage(raw: &str) -> Option<Identity> {
    let project = option_env!("NIMBRA_SUPABASE_URL").filter(|url| !url.is_empty())?;
    session(raw, &format!("{project}/auth/v1"), Utc::now().timestamp())
        .ok()
        .map(|auth| auth.identity)
}

fn decode<T: DeserializeOwned>(response: ureq::Response) -> Result<T> {
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_RESPONSE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNAVAILABLE)?;
    if bytes.len() as u64 > MAX_RESPONSE {
        return Err("The calendar response is too large.");
    }
    serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)
}

fn display_label(label: String) -> String {
    label
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(150)
        .collect()
}

enum Read<'a> {
    Accounts,
    Calendars,
    Events(&'a Range),
    Event {
        id: &'a str,
        range: Option<&'a Range>,
    },
}

impl Read<'_> {
    fn body(self, target: &Target) -> Value {
        match self {
            Self::Accounts => json!({"action": "accounts.list"}),
            Self::Calendars => json!({"action": "calendars.list", "accountId": target.account_id}),
            Self::Events(range) => json!({
                "action":"events.list", "accountId":target.account_id, "calendarId":target.calendar_id, "range":range
            }),
            Self::Event { id, range } => json!({
                "action":"events.get", "accountId":target.account_id, "calendarId":target.calendar_id, "eventId":id, "range":range
            }),
        }
    }
}

pub(crate) enum Completed {
    Data(Value),
    Proposal(Proposal),
}

pub(crate) fn pair(
    access: &mut CalendarAccess,
    session: super::protocol::SessionKey,
    now: Instant,
) -> super::protocol::Reply {
    access.pair_for(session, now, "calendar",
        "In Nimbra open Account and calendars, select a calendar, and verify this code in Assistant calendar access.")
}

#[cfg(test)]
#[path = "calendar_tests.rs"]
mod tests;
