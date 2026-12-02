use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::time::Duration;

use super::*;

const USER: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
const LOGIN: &str = "33333333-3333-4333-8333-333333333333";
const ISSUER: &str = "https://workspace.test/auth/v1";
const CURRENT: &str = "\"current\"";

fn stored(sub: &str, user: &str, login: &str, exp: i64, issuer: &str) -> String {
    let claim = json!({"sub":sub,"session_id":login,"exp":exp,"iss":issuer});
    let token = format!("e30.{}.test", URL_SAFE_NO_PAD.encode(claim.to_string()));
    json!({"access_token":token,"user":{"id":user}}).to_string()
}

#[test]
fn refreshed_jwt_has_same_authority_and_a_new_login_does_not() {
    let before = session(&stored(USER, USER, LOGIN, 600, ISSUER), ISSUER, 100).unwrap();
    let refresh = session(&stored(USER, USER, LOGIN, 1200, ISSUER), ISSUER, 590).unwrap();
    assert_ne!(before.jwt, refresh.jwt);
    assert!(before.identity == refresh.identity);
    let relogin = session(&stored(USER, USER, OTHER, 1200, ISSUER), ISSUER, 590).unwrap();
    assert!(before.identity != relogin.identity);
    assert_eq!(
        session(&stored(USER, OTHER, LOGIN, 600, ISSUER), ISSUER, 100).err(),
        Some(SIGN_IN)
    );
    assert_eq!(
        session(&stored(USER, USER, LOGIN, 600, ISSUER), ISSUER, 595).err(),
        Some(SIGN_IN)
    );
    assert_eq!(
        session(
            &stored(USER, USER, LOGIN, 600, ISSUER),
            "https://other.test/auth/v1",
            100
        )
        .err(),
        Some(SIGN_IN)
    );
}

fn draft_input() -> EventDraft {
    EventDraft {
        title: "Budget review".into(),
        location: "Meeting room".into(),
        all_day: false,
        start: "2026-12-01T10:00:00+01:00".into(),
        end: "2026-12-01T11:00:00+01:00".into(),
    }
}

fn approved_calendar(identity: Identity) -> Scope {
    Scope {
        identity,
        target: Target {
            account_id: USER.into(),
            calendar_id: "signed-calendar-reference".into(),
        },
        user_label: "Test User".into(),
        calendar_label: "Work".into(),
        account_label: "Provider account".into(),
        writable: true,
        whole_seconds: false,
    }
}

#[test]
fn calendar_pairing_is_separate_and_proposal_cannot_replace_or_reuse_an_old_grant() {
    use crate::mcp::protocol::SessionKey;

    let first = SessionKey([1; 32]);
    let second = SessionKey([2; 32]);
    let now = Instant::now();
    let mut mail = crate::mcp::Access::default();
    let mut calendar = CalendarAccess::default();
    mail.pair(first, now);
    pair(&mut calendar, first, now);
    let Some(crate::mcp::Review::Pair(mail_code)) = mail.status(now) else {
        panic!("no mail pairing")
    };
    let Some(CalendarReview::Pair(calendar_code)) = calendar.status(now) else {
        panic!("no calendar pairing")
    };
    assert_ne!(mail_code.code(), calendar_code.code());
    let auth = session(&stored(USER, USER, LOGIN, 600, ISSUER), ISSUER, 100).unwrap();
    let scope = approved_calendar(auth.identity.clone());
    assert!(!calendar.approve(mail_code, scope.clone(), now));
    assert!(calendar.approve(calendar_code, scope.clone(), now));
    assert!(mail.grant(first, now).is_none());
    assert!(calendar.grant(second, now).is_none());

    let grant = calendar.grant(first, now).unwrap();
    let id = proposal_id().unwrap();
    let proposal = Proposal {
        id: id.clone(),
        target: scope.target.clone(),
        action: "create",
        event_id: None,
        version: None,
        request_id: Some(id),
        event: Some(draft_input()),
    };
    assert!(calendar.put(&grant, proposal).is_ok());
    let Some(CalendarReview::Connected(_, Some(original))) = calendar.status(now) else {
        panic!("no staged proposal")
    };
    calendar.close(second);
    assert!(calendar.is_current(&grant, now));
    calendar.close(first);
    pair(&mut calendar, first, now);
    let Some(CalendarReview::Pair(current)) = calendar.status(now) else {
        panic!("no new pairing")
    };
    assert!(calendar.approve(current, scope, now));
    assert!(calendar.take_draft(&grant, &original).is_none());
    assert!(!calendar.is_current(&grant, now));
}

#[test]
fn drafts_preserve_time_precision_and_reject_invalid_bounds() {
    let mut event = draft_input();
    event.start = "2026-12-01T10:00:00.123+01:00".into();
    assert!(draft(event.clone(), true).is_err());
    assert_eq!(
        draft(event, false).unwrap().start,
        "2026-12-01T09:00:00.123Z"
    );
    let range = Range::parse("2026-12-01T00:00:00+01:00", "2026-12-02T00:00:00+01:00").unwrap();
    assert_eq!(range.start_date, "2026-12-01");
    assert_eq!(range.end_date, "2026-12-02");
    assert!(Range::parse("2026-12-01T00:00:00Z", "2026-04-04T00:00:00Z").is_err());
    assert!(Range::parse("2026-12-01T00:00:00Z", "2027-04-04T00:00:00Z").is_err());
}

fn request_body(connection: &std::net::TcpStream) -> Value {
    let mut reader = BufReader::new(connection);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(
        line.trim_end(),
        "POST /functions/v1/calendar-api/read HTTP/1.1"
    );
    let mut content_length = 0;
    let mut auth = false;
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').unwrap();
        if key.eq_ignore_ascii_case("content-length") {
            content_length = value.trim().parse::<usize>().unwrap();
        }
        if key.eq_ignore_ascii_case("authorization") {
            assert_eq!(value.trim(), "Bearer fixture");
            auth = true;
        }
    }
    assert!(auth);
    let mut buffer = vec![0; content_length];
    reader.read_exact(&mut buffer).unwrap();
    let body: Value = serde_json::from_slice(&buffer).unwrap();
    assert_eq!(body["accountId"], USER);
    assert_eq!(body["calendarId"], "signed-calendar-reference");
    body
}

#[test]
fn production_http_encoder_uses_only_read_route_and_binds_expected_version() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client {
        project: format!("http://{}", listener.local_addr().unwrap()),
        key: "sb_publishable_fixture",
        http: ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(Duration::from_secs(3))
            .build(),
    };
    let service = std::thread::spawn(move || {
        let event = json!({
            "id": "event-1", "title": "Budget review", "location": "Meeting room", "allDay": false,
            "start": "2026-12-01T09:00:00Z", "end": "2026-12-01T10:00:00Z",
            "version": CURRENT, "readOnly": null
        });
        for action in ["events.list", "events.get", "events.get"] {
            let (mut connection, _) = listener.accept().unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let body = request_body(&connection);
            assert_eq!(body["action"], action);
            let result = if action == "events.list" {
                assert_eq!(body["range"]["startDate"], "2026-12-01");
                assert!(body.get("query").is_none());
                json!({"items":[event], "warnings":[]})
            } else {
                assert_eq!(body["eventId"], "event-1");
                assert!(body.get("version").is_none());
                json!({"event":event})
            };
            write!(connection, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{result}", result.to_string().len()).unwrap();
        }
    });
    let auth = Auth {
        identity: Identity {
            user: USER.into(),
            session: LOGIN.into(),
        },
        jwt: "fixture".into(),
    };
    let scope = approved_calendar(auth.identity.clone());
    let list = client
        .search(
            &auth,
            &scope,
            EventSearch {
                from: "2026-12-01T00:00:00+01:00".into(),
                to: "2026-12-02T00:00:00+01:00".into(),
                query: "meeting room".into(),
            },
        )
        .unwrap();
    assert_eq!(list["items"][0]["id"], "event-1");

    assert_eq!(
        client
            .prepare(
                &auth,
                &scope,
                EventProposal::Delete {
                    event_id: "event-1".into(),
                    version: "\"older\"".into(),
                }
            )
            .err(),
        Some(CHANGED)
    );
    let proposal = client
        .prepare(
            &auth,
            &scope,
            EventProposal::Update {
                event_id: "event-1".into(),
                version: CURRENT.into(),
                event: draft_input(),
            },
        )
        .unwrap();
    let handed_off = serde_json::to_value(proposal).unwrap();
    assert_eq!(handed_off["action"], "update");
    assert_eq!(handed_off["eventId"], "event-1");
    assert_eq!(handed_off["version"], CURRENT);
    assert_eq!(handed_off["calendarId"], "signed-calendar-reference");
    assert_eq!(handed_off["event"]["start"], "2026-12-01T09:00:00.000Z");

    let added = client
        .prepare(
            &auth,
            &scope,
            EventProposal::Create {
                event: draft_input(),
            },
        )
        .unwrap();
    let added = serde_json::to_value(added).unwrap();
    assert_eq!(added["action"], "create");
    assert_eq!(added["id"], added["requestId"]);
    assert!(uuid(added["id"].as_str().unwrap()));
    assert!(added.get("eventId").is_none());
    service.join().unwrap();
}
