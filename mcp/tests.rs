use std::io::Cursor;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use nimbra_core::mail::{Provider, View};
use nimbra_core::mailstore::{self, MailStore};
use nimbra_core::testing::Fake;
use serde_json::{Value, json};

use super::access::{Access, Account, Review};
use super::protocol::{Command, Draft, ReadMail, Reply, Request, SearchMail, SessionKey, serve};

const FIRST: SessionKey = SessionKey([1; 32]);
const SECOND: SessionKey = SessionKey([2; 32]);

fn account(generation: u64) -> Account {
    Account {
        id: "mail".into(),
        email: "local@example.com".into(),
        generation,
    }
}

fn draft(body: &str) -> Draft {
    Draft {
        to: vec!["receiver@example.com".into()],
        cc: vec!["copy@example.com".into()],
        bcc: vec!["private@example.com".into()],
        subject: "Review me".into(),
        body: body.into(),
    }
}

fn result(reply: Reply) -> Value {
    match reply {
        Reply::Ok(json) => json,
        Reply::Error(error) => panic!("Tool failed: {error}"),
    }
}

#[test]
fn stdio_initializes_lists_tools_and_keeps_authority_out_of_arguments() {
    let requests = [
        json!({"jsonrpc":"2.0","id":0,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}
        }}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":"list","method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"request_access"}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{
            "name":"search_mail","arguments":{"query":"review"}
        }}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{
            "name":"search_mail","arguments":{"query":"review","account":"second"}
        }}),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"send_mail"}}),
    ];
    let frames = requests
        .into_iter()
        .map(|value| format!("{value}\n"))
        .collect::<String>();
    let mut output = Vec::new();
    let mut state = Access::default();
    let mut seen = Vec::new();
    serve(Cursor::new(frames), &mut output, |envelope| {
        seen.push(envelope.session.0);
        match &envelope.request {
            Request::Pair => state.pair(envelope.session, Instant::now()),
            Request::Call(Command::SearchMail(search)) => {
                assert_eq!(search.query, "review");
                assert!(state.grant(envelope.session, Instant::now()).is_none());
                super::denied()
            }
            Request::Close => {
                state.close(envelope.session);
                Reply::Ok(Value::Null)
            }
            _ => panic!("Unexpected request"),
        }
    })
    .unwrap();

    let messages: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(messages.len(), 7);
    assert_eq!(messages[0]["error"]["code"], -32002);
    assert_eq!(messages[1]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(messages[2]["id"], "list");
    let tools = messages[2]["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|tool| tool["name"] == "prepare_mail_draft")
    );
    assert!(tools.iter().all(|tool| tool["name"] != "send_mail"));
    let pairing = messages[3]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let pairing: Value = serde_json::from_str(pairing).unwrap();
    assert_eq!(pairing["status"], "pending");
    assert_eq!(pairing["code"].as_str().unwrap().len(), 9);
    assert_eq!(messages[4]["result"]["isError"], true);
    assert_eq!(messages[5]["error"]["code"], -32602);
    assert_eq!(messages[6]["error"]["code"], -32602);
    assert_eq!(seen.len(), 3);
    assert!(seen.windows(2).all(|pair| pair[0] == pair[1]));
}

#[test]
fn approval_binds_pairing_and_account_across_denial_expiry_and_reconnect() {
    let mut access = Access::default();
    let now = Instant::now();
    let approved_account = account(0);
    assert!(access.grant(FIRST, now).is_none());
    access.pair(FIRST, now);
    let Some(Review::Pair(first)) = access.status(now) else {
        panic!("Missing pending pairing")
    };
    assert!(matches!(access.pair(SECOND, now), Reply::Error(_)));
    access.close(SECOND);
    access.dismiss(first);
    access.pair(FIRST, now);
    access.approve(first, approved_account.clone(), now);
    assert!(access.grant(FIRST, now).is_none());
    access.close(FIRST);
    access.pair(SECOND, now);
    access.approve(first, approved_account.clone(), now);
    assert!(access.grant(SECOND, now).is_none());
    let Some(Review::Pair(second)) = access.status(now) else {
        panic!("Missing replacement pairing")
    };
    let expired = now + Duration::from_secs(120);
    access.approve(second, approved_account.clone(), expired);
    assert!(access.grant(SECOND, expired).is_none());

    access.pair(FIRST, expired);
    let Some(Review::Pair(current)) = access.status(expired) else {
        panic!("Missing current pairing")
    };
    access.approve(current, approved_account.clone(), expired);
    let grant = access.grant(FIRST, expired).unwrap();
    assert!(access.session_is_current(&grant, Some(&approved_account), expired));
    assert!(access.grant(SECOND, expired).is_none());
    assert!(!access.session_is_current(&grant, Some(&account(1)), expired));
    assert!(access.grant(FIRST, expired).is_none());
}

#[test]
fn review_consumes_only_the_same_unmodified_proposal() {
    let mut access = Access::default();
    let now = Instant::now();
    let account = account(0);
    access.pair(FIRST, now);
    let Some(Review::Pair(pairing)) = access.status(now) else {
        panic!("Missing pairing")
    };
    access.approve(pairing, account.clone(), now);
    let grant = access.grant(FIRST, now).unwrap();
    assert!(matches!(
        access.stage(&grant, draft("unsafe\r\nline")),
        Reply::Error(_)
    ));
    let mut invalid = draft("duplicate");
    invalid.to.push("RECEIVER@example.com".into());
    assert!(matches!(access.stage(&grant, invalid), Reply::Error(_)));
    let exact = "Line 1\n\n  <line 2>\t\n";
    assert!(matches!(access.stage(&grant, draft(exact)), Reply::Ok(_)));
    let Some(Review::Connected(_, Some(original))) = access.status(now) else {
        panic!("Missing proposal")
    };
    assert!(matches!(
        access.stage(&grant, draft("replacement")),
        Reply::Error(_)
    ));
    let taken = access.take_draft(&grant, &original).unwrap();
    assert_eq!(taken.body, exact);
    assert_eq!(taken.bcc, ["private@example.com"]);
    assert!(access.take_draft(&grant, &original).is_none());
    assert!(matches!(
        access.stage(&grant, draft("new proposal")),
        Reply::Ok(_)
    ));
    assert!(access.take_draft(&grant, &original).is_none());
    access.disconnect(&grant);
    assert!(access.take_draft(&grant, &original).is_none());
    assert!(access.grant(FIRST, now).is_none());
}

#[test]
fn reads_use_the_scoped_engine_index_and_never_mutate_mail() -> anyhow::Result<()> {
    struct TestIndex(std::sync::Arc<MailStore>);
    impl Drop for TestIndex {
        fn drop(&mut self) {
            self.0.close();
            if let Some(dir) = self.0.path().parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    let first = Fake::new("first@example.com");
    let second = Fake::new("second@example.com");
    let one = TestIndex(MailStore::temp());
    let two = TestIndex(MailStore::temp());
    let timestamp = chrono::Utc::now().timestamp_millis();
    for (provider, id, index) in [(&first, "one", &one.0), (&second, "two", &two.0)] {
        let mut row = Fake::thread(id, &["INBOX", "UNREAD"], timestamp);
        row.subject = "Quarterly review".into();
        provider.add(row);
        mailstore::page(&**provider, index, View::Inbox, None, None, 10)?;
    }
    let search = Command::SearchMail(SearchMail {
        query: "Quarterly review".into(),
        limit: 10,
    });
    let results = result(super::mail::read(&one.0, &*first, search));
    assert_eq!(results["threads"].as_array().unwrap().len(), 1);
    assert_eq!(results["threads"][0]["thread_id"], "one");
    let read = |id: &str| {
        Command::ReadMail(ReadMail {
            thread_id: id.into(),
            offset: 0,
        })
    };
    assert!(matches!(
        super::mail::read(&one.0, &*first, read("two")),
        Reply::Error(_)
    ));
    let fetched = result(super::mail::read(&one.0, &*first, read("one")));
    assert_eq!(fetched["messages"].as_array().unwrap().len(), 1);
    assert!(!fetched["messages"][0]["body"].as_str().unwrap().is_empty());

    assert!(
        one.0
            .keep_thread("one", Provider::thread(&*first, "one")?)?
    );
    first.offline.store(true, Ordering::SeqCst);
    assert_eq!(
        result(super::mail::read(&one.0, &*first, read("one"))),
        fetched
    );
    assert!(first.asked().is_empty());
    assert!(first.sent.lock().unwrap().is_empty());
    assert!(first.drafts.lock().unwrap().is_empty());
    Ok(())
}
